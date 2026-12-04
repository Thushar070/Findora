//! Safe, resource-bounded local text extraction for Findora.

use findora_common::ExtractionConfig;
use findora_storage::ExtractionStatus;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

/// Explicit extraction version fingerprint. Bump to invalidate cached extractions on extractor changes.
pub const EXTRACTOR_VERSION: i64 = 1;

/// Result of extracting text from a single file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionOutcome {
    pub status: ExtractionStatus,
    pub text: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupportedKind {
    PlainText,
    Docx,
    Pdf,
}

fn classify_extension(ext: Option<&str>) -> Option<SupportedKind> {
    let lower = ext?.trim().trim_start_matches('.').to_ascii_lowercase();
    match lower.as_str() {
        "txt" | "md" | "mdx" | "json" | "yaml" | "yml" | "toml" | "xml" | "html" | "htm"
        | "css" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "java" | "py" | "rs" | "c"
        | "h" | "cpp" | "hpp" | "cc" | "sql" | "sh" | "bash" | "zsh" | "csv" => {
            Some(SupportedKind::PlainText)
        }
        "docx" => Some(SupportedKind::Docx),
        "pdf" => Some(SupportedKind::Pdf),
        _ => None,
    }
}

/// Returns true if the extension is supported for local text extraction.
#[must_use]
pub fn is_supported_extension(ext: Option<&str>) -> bool {
    classify_extension(ext).is_some()
}

/// Normalizes whitespace/control characters and truncates safely at `max_chars`.
#[must_use]
pub fn normalize_extracted_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_space = true;
    let mut count = 0usize;

    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        if ch == '\0' {
            continue;
        }
        if ch.is_whitespace() || ch.is_control() {
            if !prev_space {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
        } else {
            out.push(ch);
            count += 1;
            prev_space = false;
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ExtractionOutcome> {
    let sym_meta = std::fs::symlink_metadata(path).map_err(|e| ExtractionOutcome {
        status: ExtractionStatus::Error,
        text: None,
        error: Some(format!("stat failed: {e}")),
    })?;

    if !sym_meta.file_type().is_file() {
        return Err(ExtractionOutcome {
            status: ExtractionStatus::Unsupported,
            text: None,
            error: Some("not a regular file".to_string()),
        });
    }

    if sym_meta.len() > max_bytes {
        return Err(ExtractionOutcome {
            status: ExtractionStatus::SkippedOversized,
            text: None,
            error: Some(format!(
                "file size {} exceeds limit {}",
                sym_meta.len(),
                max_bytes
            )),
        });
    }

    let file = std::fs::File::open(path).map_err(|e| ExtractionOutcome {
        status: ExtractionStatus::Error,
        text: None,
        error: Some(format!("open failed: {e}")),
    })?;

    let mut buf = Vec::with_capacity((sym_meta.len() as usize).min(1024 * 1024));
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ExtractionOutcome {
            status: ExtractionStatus::Error,
            text: None,
            error: Some(format!("read failed: {e}")),
        })?;

    if (buf.len() as u64) > max_bytes {
        return Err(ExtractionOutcome {
            status: ExtractionStatus::SkippedOversized,
            text: None,
            error: Some("file grew beyond max_file_bytes during read".to_string()),
        });
    }

    Ok(buf)
}

fn extract_docx_bytes(bytes: &[u8], max_chars: usize) -> Result<String, String> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| format!("invalid docx zip: {e}"))?;
    let doc_xml = archive
        .by_name("word/document.xml")
        .map_err(|e| format!("missing word/document.xml: {e}"))?;

    let mut xml_str = String::new();
    doc_xml
        .take(16 * 1024 * 1024)
        .read_to_string(&mut xml_str)
        .map_err(|e| format!("failed reading document.xml: {e}"))?;

    let mut reader = Reader::from_str(&xml_str);
    let mut collected = String::new();
    let mut in_text_node = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.local_name().as_ref() == "t" => {
                in_text_node = true;
            }
            Ok(Event::Text(e)) if in_text_node => {
                collected.push_str(&e.xml_content(Default::default()));
            }
            Ok(Event::End(e)) => {
                let local = e.local_name();
                if local.as_ref() == "t" {
                    in_text_node = false;
                } else if local.as_ref() == "p" || local.as_ref() == "tr" {
                    collected.push('\n');
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("docx xml parse error: {e}")),
            _ => {}
        }
        if collected.len() > max_chars.saturating_mul(2) {
            break;
        }
    }

    Ok(normalize_extracted_text(&collected, max_chars))
}

fn extract_pdf_bytes(bytes: &[u8], max_chars: usize) -> Result<String, String> {
    let owned = bytes.to_vec();
    let res = std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem(&owned));
    match res {
        Ok(Ok(text)) => Ok(normalize_extracted_text(&text, max_chars)),
        Ok(Err(e)) => Err(format!("pdf extraction error: {e}")),
        Err(_) => Err("pdf parser panicked on malformed input".to_string()),
    }
}

/// Extracts and normalizes text from `path` using bounded memory and format-aware parsing.
#[must_use]
pub fn extract_file_text(
    path: &Path,
    extension: Option<&str>,
    config: &ExtractionConfig,
) -> ExtractionOutcome {
    let Some(kind) = classify_extension(extension) else {
        return ExtractionOutcome {
            status: ExtractionStatus::Unsupported,
            text: None,
            error: None,
        };
    };

    let bytes = match read_bounded_bytes(path, config.max_file_bytes) {
        Ok(b) => b,
        Err(outcome) => return outcome,
    };

    if bytes.is_empty() {
        return ExtractionOutcome {
            status: ExtractionStatus::Ok,
            text: Some(String::new()),
            error: None,
        };
    }

    match kind {
        SupportedKind::PlainText => {
            let sample_len = bytes.len().min(8192);
            if bytes[..sample_len].contains(&0) {
                return ExtractionOutcome {
                    status: ExtractionStatus::Unsupported,
                    text: None,
                    error: Some("binary NUL byte detected in text file".to_string()),
                };
            }
            let lossy = String::from_utf8_lossy(&bytes);
            let normalized = normalize_extracted_text(&lossy, config.max_extracted_chars);
            ExtractionOutcome {
                status: ExtractionStatus::Ok,
                text: Some(normalized),
                error: None,
            }
        }
        SupportedKind::Docx => match extract_docx_bytes(&bytes, config.max_extracted_chars) {
            Ok(text) => ExtractionOutcome {
                status: ExtractionStatus::Ok,
                text: Some(text),
                error: None,
            },
            Err(err) => ExtractionOutcome {
                status: ExtractionStatus::Error,
                text: None,
                error: Some(err),
            },
        },
        SupportedKind::Pdf => match extract_pdf_bytes(&bytes, config.max_extracted_chars) {
            Ok(text) => ExtractionOutcome {
                status: ExtractionStatus::Ok,
                text: Some(text),
                error: None,
            },
            Err(err) => ExtractionOutcome {
                status: ExtractionStatus::Error,
                text: None,
                error: Some(err),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn fresh_temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn build_minimal_docx(path: &Path, text: &str) {
        let file = std::fs::File::create(path).expect("create docx");
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("word/document.xml", SimpleFileOptions::default())
            .expect("start xml");
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body>
            </w:document>"#
        );
        zip.write_all(xml.as_bytes()).expect("write xml");
        zip.finish().expect("finish zip");
    }

    #[test]
    fn extracts_source_and_text_formats_and_handles_invalid_utf8_empty_binary_and_oversized() {
        let dir = fresh_temp_dir("findora_extract_text");
        let cfg = ExtractionConfig {
            max_file_bytes: 128,
            max_extracted_chars: 1000,
            max_pdf_pages: 10,
        };

        // Rust source
        let rs_path = dir.join("bfs.rs");
        std::fs::write(&rs_path, "pub fn bfs() { /* breadth first search */ }").expect("write");
        let out_rs = extract_file_text(&rs_path, Some("rs"), &cfg);
        assert_eq!(out_rs.status, ExtractionStatus::Ok);
        assert!(out_rs.text.expect("text").contains("breadth first search"));

        // Invalid UTF-8
        let bad_utf8 = dir.join("bad.txt");
        std::fs::write(&bad_utf8, [b'h', b'i', b' ', 0xff, 0xfe]).expect("write");
        let out_bad = extract_file_text(&bad_utf8, Some("txt"), &cfg);
        assert_eq!(out_bad.status, ExtractionStatus::Ok);
        assert!(out_bad.text.expect("text").starts_with("hi"));

        // Binary file disguised as .txt
        let bin = dir.join("bin.txt");
        std::fs::write(&bin, [0x7f, b'E', b'L', b'F', 0x00, 0x01]).expect("write");
        assert_eq!(
            extract_file_text(&bin, Some("txt"), &cfg).status,
            ExtractionStatus::Unsupported
        );

        // Empty file
        let empty = dir.join("empty.py");
        std::fs::write(&empty, b"").expect("write");
        let out_empty = extract_file_text(&empty, Some("py"), &cfg);
        assert_eq!(out_empty.status, ExtractionStatus::Ok);
        assert_eq!(out_empty.text.as_deref(), Some(""));

        // Oversized file
        let big = dir.join("big.json");
        std::fs::write(&big, "x".repeat(256)).expect("write");
        assert_eq!(
            extract_file_text(&big, Some("json"), &cfg).status,
            ExtractionStatus::SkippedOversized
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_docx_and_handles_corrupted_docx_and_pdf_gracefully() {
        let dir = fresh_temp_dir("findora_extract_docs");
        let cfg = ExtractionConfig::default();

        let docx = dir.join("syllabus.docx");
        build_minimal_docx(&docx, "Computer Networks Syllabus TCP IP");
        let out = extract_file_text(&docx, Some("docx"), &cfg);
        assert_eq!(out.status, ExtractionStatus::Ok);
        assert_eq!(
            out.text.as_deref(),
            Some("Computer Networks Syllabus TCP IP")
        );

        let bad_docx = dir.join("corrupt.docx");
        std::fs::write(&bad_docx, b"not a zip archive").expect("write");
        assert_eq!(
            extract_file_text(&bad_docx, Some("docx"), &cfg).status,
            ExtractionStatus::Error
        );

        let bad_pdf = dir.join("corrupt.pdf");
        std::fs::write(&bad_pdf, b"%PDF-1.4\ncorrupt garbage bytes").expect("write");
        assert_eq!(
            extract_file_text(&bad_pdf, Some("pdf"), &cfg).status,
            ExtractionStatus::Error
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
