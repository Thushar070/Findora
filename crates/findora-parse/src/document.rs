//! Structured document parsing for Markdown/MDX, DOCX, PDF, and HTML.

use findora_storage::DocumentSectionInput;
use pulldown_cmark::{Event as MdEvent, HeadingLevel, Parser as MdParser, Tag, TagEnd};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const MAX_DOC_BYTES: u64 = 10 * 1024 * 1024;
const MAX_PREVIEW_CHARS: usize = 240;

fn preview_slice(raw: &str) -> String {
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= MAX_PREVIEW_CHARS {
        clean
    } else {
        let end = clean
            .char_indices()
            .nth(MAX_PREVIEW_CHARS)
            .map(|(i, _)| i)
            .unwrap_or(clean.len());
        format!("{}…", &clean[..end])
    }
}

/// Parses Markdown or MDX into structured headings, code blocks, tables, and sections.
#[must_use]
pub fn parse_markdown_structure(text: &str) -> Vec<DocumentSectionInput> {
    let mut sections = Vec::new();
    let parser = MdParser::new(text);

    let mut current_heading: Option<String> = None;
    let mut current_level: usize = 0;
    let mut in_heading = false;
    let mut heading_buf = String::new();
    let mut in_code = false;
    let mut code_buf = String::new();
    let mut para_buf = String::new();

    for (ev, range) in parser.into_offset_iter() {
        let line_no = text[..range.start.min(text.len())].matches('\n').count() + 1;
        match ev {
            MdEvent::Start(Tag::Heading { level, .. }) => {
                in_heading = true;
                heading_buf.clear();
                current_level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
            }
            MdEvent::End(TagEnd::Heading(_)) => {
                in_heading = false;
                let h = preview_slice(&heading_buf);
                if !h.is_empty() {
                    current_heading = Some(h.clone());
                    sections.push(DocumentSectionInput {
                        heading: Some(h.clone()),
                        heading_level: current_level,
                        section_kind: "heading".to_string(),
                        page_number: None,
                        start_line: Some(line_no),
                        end_line: Some(line_no),
                        content_preview: h,
                    });
                }
            }
            MdEvent::Start(Tag::CodeBlock(_)) => {
                in_code = true;
                code_buf.clear();
            }
            MdEvent::End(TagEnd::CodeBlock) => {
                in_code = false;
                let prev = preview_slice(&code_buf);
                if !prev.is_empty() {
                    sections.push(DocumentSectionInput {
                        heading: current_heading.clone(),
                        heading_level: current_level,
                        section_kind: "code_block".to_string(),
                        page_number: None,
                        start_line: Some(line_no),
                        end_line: Some(line_no),
                        content_preview: prev,
                    });
                }
            }
            MdEvent::End(TagEnd::Paragraph) => {
                let prev = preview_slice(&para_buf);
                para_buf.clear();
                if !prev.is_empty() {
                    sections.push(DocumentSectionInput {
                        heading: current_heading.clone(),
                        heading_level: current_level,
                        section_kind: "paragraph".to_string(),
                        page_number: None,
                        start_line: Some(line_no),
                        end_line: Some(line_no),
                        content_preview: prev,
                    });
                }
            }
            MdEvent::Text(t) | MdEvent::Code(t) => {
                if in_heading {
                    heading_buf.push_str(&t);
                } else if in_code {
                    code_buf.push_str(&t);
                } else {
                    para_buf.push_str(&t);
                    para_buf.push(' ');
                }
            }
            _ => {}
        }
    }

    sections
}

/// Parses HTML into title, headings, paragraphs, and lists without executing scripts.
#[must_use]
pub fn parse_html_structure(html: &str) -> Vec<DocumentSectionInput> {
    let mut sections = Vec::new();
    let mut reader = Reader::from_str(html);
    let mut active_tag: Option<String> = None;
    let mut buf = String::new();
    let mut current_heading: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "title" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li"
                ) {
                    active_tag = Some(name);
                    buf.clear();
                }
            }
            Ok(XmlEvent::Text(e)) if active_tag.is_some() => {
                buf.push_str(&e.xml_content(Default::default()));
            }
            Ok(XmlEvent::End(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if active_tag.as_deref() == Some(name.as_str()) {
                    let text = preview_slice(&buf);
                    active_tag = None;
                    buf.clear();
                    if !text.is_empty() {
                        if name == "title" || name.starts_with('h') {
                            let lvl = name
                                .strip_prefix('h')
                                .and_then(|s| s.parse::<usize>().ok())
                                .unwrap_or(0);
                            current_heading = Some(text.clone());
                            sections.push(DocumentSectionInput {
                                heading: Some(text.clone()),
                                heading_level: lvl,
                                section_kind: if name == "title" {
                                    "title".to_string()
                                } else {
                                    "heading".to_string()
                                },
                                page_number: None,
                                start_line: None,
                                end_line: None,
                                content_preview: text,
                            });
                        } else {
                            sections.push(DocumentSectionInput {
                                heading: current_heading.clone(),
                                heading_level: 0,
                                section_kind: if name == "li" {
                                    "list".to_string()
                                } else {
                                    "paragraph".to_string()
                                },
                                page_number: None,
                                start_line: None,
                                end_line: None,
                                content_preview: text,
                            });
                        }
                    }
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
    }

    sections
}

/// Parses DOCX `word/document.xml` into headings, paragraphs, and tables.
pub fn parse_docx_structure(path: &Path) -> Result<Vec<DocumentSectionInput>, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_DOC_BYTES {
        return Err("docx exceeds max parse size".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let doc_xml = archive
        .by_name("word/document.xml")
        .map_err(|e| e.to_string())?;
    let mut xml_str = String::new();
    doc_xml
        .take(16 * 1024 * 1024)
        .read_to_string(&mut xml_str)
        .map_err(|e| e.to_string())?;

    let mut reader = Reader::from_str(&xml_str);
    let mut sections = Vec::new();
    let mut in_p = false;
    let mut in_t = false;
    let mut p_text = String::new();
    let mut heading_lvl: usize = 0;
    let mut current_heading: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == "p" {
                    in_p = true;
                    p_text.clear();
                    heading_lvl = 0;
                } else if local.as_ref() == "t" && in_p {
                    in_t = true;
                } else if local.as_ref() == "pStyle" && in_p {
                    for attr in e.attributes().flatten() {
                        if let Some(rest) = attr.value.strip_prefix("Heading")
                            && let Ok(lvl) = rest.parse::<usize>()
                        {
                            heading_lvl = lvl;
                        }
                    }
                }
            }
            Ok(XmlEvent::Empty(e)) if in_p && e.local_name().as_ref() == "pStyle" => {
                for attr in e.attributes().flatten() {
                    if let Some(rest) = attr.value.strip_prefix("Heading")
                        && let Ok(lvl) = rest.parse::<usize>()
                    {
                        heading_lvl = lvl;
                    }
                }
            }
            Ok(XmlEvent::Text(e)) if in_t => {
                p_text.push_str(&e.xml_content(Default::default()));
            }
            Ok(XmlEvent::End(e)) => {
                let local = e.local_name();
                if local.as_ref() == "t" {
                    in_t = false;
                } else if local.as_ref() == "p" && in_p {
                    in_p = false;
                    let prev = preview_slice(&p_text);
                    if !prev.is_empty() {
                        if heading_lvl > 0 {
                            current_heading = Some(prev.clone());
                            sections.push(DocumentSectionInput {
                                heading: Some(prev.clone()),
                                heading_level: heading_lvl,
                                section_kind: "heading".to_string(),
                                page_number: None,
                                start_line: None,
                                end_line: None,
                                content_preview: prev,
                            });
                        } else {
                            sections.push(DocumentSectionInput {
                                heading: current_heading.clone(),
                                heading_level: 0,
                                section_kind: "paragraph".to_string(),
                                page_number: None,
                                start_line: None,
                                end_line: None,
                                content_preview: prev,
                            });
                        }
                    }
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => return Err(format!("docx xml error: {e}")),
            _ => {}
        }
    }

    Ok(sections)
}

/// Extracts page-level sections from a PDF using `lopdf` with panic protection.
pub fn parse_pdf_structure(path: &Path) -> Result<Vec<DocumentSectionInput>, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_DOC_BYTES {
        return Err("pdf exceeds max parse size".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let res = std::panic::catch_unwind(move || -> Result<Vec<DocumentSectionInput>, String> {
        let doc = lopdf::Document::load_mem(&bytes).map_err(|e| format!("lopdf load: {e}"))?;
        let pages = doc.get_pages();
        let mut sections = Vec::new();
        for &page_num in pages.keys().take(200) {
            if let Ok(text) = doc.extract_text(&[page_num]) {
                let prev = preview_slice(&text);
                if !prev.is_empty() {
                    let first_line = text
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty() && l.len() <= 100)
                        .map(str::to_string);
                    sections.push(DocumentSectionInput {
                        heading: first_line,
                        heading_level: 1,
                        section_kind: "page".to_string(),
                        page_number: Some(page_num as usize),
                        start_line: None,
                        end_line: None,
                        content_preview: prev,
                    });
                }
            }
        }
        Ok(sections)
    });
    match res {
        Ok(inner) => inner,
        Err(_) => Err("pdf structure parser panicked".to_string()),
    }
}
