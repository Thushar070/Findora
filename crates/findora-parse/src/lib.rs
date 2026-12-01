//! Structured document and Tree-sitter source-code parsing for Findora.

pub mod code;
pub mod document;

use code::CodeLanguage;
use findora_storage::{DocumentSectionInput, RelationshipInput, SymbolInput};
use std::io::Read;
use std::path::Path;

/// Current structured parser schema/logic version.
pub const PARSER_VERSION: i64 = 1;

const MAX_PARSE_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Structured parsing outcome for a single file.
#[derive(Debug, Clone)]
pub struct ParseOutcome {
    pub status: &'static str,
    pub error: Option<String>,
    pub symbols: Vec<SymbolInput>,
    pub relationships: Vec<RelationshipInput>,
    pub sections: Vec<DocumentSectionInput>,
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.file_type().is_file() {
        return Err("not a regular file".to_string());
    }
    if meta.len() > MAX_PARSE_FILE_BYTES {
        return Err(format!("file size {} exceeds parser limit", meta.len()));
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(256 * 1024));
    file.take(MAX_PARSE_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let sample = &buf[..buf.len().min(4096)];
    if sample.contains(&0) {
        return Err("binary NUL byte detected".to_string());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Parses `path` into symbols, relationships, and/or document sections.
/// Never executes code or modifies source files.
#[must_use]
pub fn parse_file_structure(path: &Path, extension: Option<&str>) -> ParseOutcome {
    let ext_lower = extension
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();

    if ext_lower == "md" || ext_lower == "mdx" {
        return match read_bounded_utf8(path) {
            Ok(txt) => ParseOutcome {
                status: "ok",
                error: None,
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections: document::parse_markdown_structure(&txt),
            },
            Err(err) => ParseOutcome {
                status: "error",
                error: Some(err),
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections: Vec::new(),
            },
        };
    }

    if ext_lower == "docx" {
        return match document::parse_docx_structure(path) {
            Ok(sections) => ParseOutcome {
                status: "ok",
                error: None,
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections,
            },
            Err(err) => ParseOutcome {
                status: "error",
                error: Some(err),
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections: Vec::new(),
            },
        };
    }

    if ext_lower == "pdf" {
        return match document::parse_pdf_structure(path) {
            Ok(sections) => ParseOutcome {
                status: "ok",
                error: None,
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections,
            },
            Err(err) => ParseOutcome {
                status: "error",
                error: Some(err),
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections: Vec::new(),
            },
        };
    }

    if let Some(lang) = CodeLanguage::from_extension(extension) {
        let src = match read_bounded_utf8(path) {
            Ok(s) => s,
            Err(err) => {
                return ParseOutcome {
                    status: "error",
                    error: Some(err),
                    symbols: Vec::new(),
                    relationships: Vec::new(),
                    sections: Vec::new(),
                };
            }
        };

        let sections = if lang == CodeLanguage::Html {
            document::parse_html_structure(&src)
        } else {
            Vec::new()
        };

        return match code::parse_source_code(lang, &src) {
            Ok((symbols, relationships)) => ParseOutcome {
                status: "ok",
                error: None,
                symbols,
                relationships,
                sections,
            },
            Err(err) => ParseOutcome {
                status: "error",
                error: Some(err),
                symbols: Vec::new(),
                relationships: Vec::new(),
                sections,
            },
        };
    }

    ParseOutcome {
        status: "unsupported",
        error: None,
        symbols: Vec::new(),
        relationships: Vec::new(),
        sections: Vec::new(),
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

    #[test]
    fn parses_rust_python_java_ts_tsx_c_cpp_and_sql() {
        let dir = fresh_temp_dir("findora_parse_code_langs");

        // Rust
        let rs = dir.join("lib.rs");
        std::fs::write(
            &rs,
            "use std::collections::VecDeque;\n/// Doc comment\npub struct Graph {}\nimpl Graph {\n    pub fn bfs(&self) { helper(); }\n}\n",
        )
        .expect("write rs");
        let out_rs = parse_file_structure(&rs, Some("rs"));
        assert_eq!(out_rs.status, "ok");
        assert!(
            out_rs
                .symbols
                .iter()
                .any(|s| s.name == "Graph" && s.kind == "struct")
        );
        assert!(
            out_rs
                .symbols
                .iter()
                .any(|s| s.name == "bfs" && s.parent_symbol.as_deref() == Some("Graph"))
        );
        assert!(
            out_rs
                .relationships
                .iter()
                .any(|r| r.relationship_kind == "import" && r.target_name.contains("VecDeque"))
        );
        assert!(
            out_rs
                .relationships
                .iter()
                .any(|r| r.relationship_kind == "call" && r.target_name == "helper")
        );

        // Python
        let py = dir.join("train.py");
        std::fs::write(
            &py,
            "import numpy as np\nclass Trainer:\n    def train_classifier(self, x):\n        return np.mean(x)\n",
        )
        .expect("write py");
        let out_py = parse_file_structure(&py, Some("py"));
        assert!(
            out_py
                .symbols
                .iter()
                .any(|s| s.name == "Trainer" && s.kind == "class")
        );
        assert!(
            out_py
                .symbols
                .iter()
                .any(|s| s.name == "train_classifier"
                    && s.parent_symbol.as_deref() == Some("Trainer"))
        );

        // Java
        let java = dir.join("AuthService.java");
        std::fs::write(
            &java,
            "import java.util.List;\npublic class AuthService extends BaseAuth {\n    public boolean authenticate(String token) { return true; }\n}\n",
        )
        .expect("write java");
        let out_java = parse_file_structure(&java, Some("java"));
        assert!(
            out_java
                .symbols
                .iter()
                .any(|s| s.name == "AuthService" && s.kind == "class")
        );
        assert!(
            out_java
                .symbols
                .iter()
                .any(|s| s.name == "authenticate" && s.kind == "method")
        );

        // TypeScript & TSX
        let tsx = dir.join("Settings.tsx");
        std::fs::write(
            &tsx,
            "import React from 'react';\nexport interface SettingsProps { open: boolean; }\nexport const SettingsPanel = () => <div />;\n",
        )
        .expect("write tsx");
        let out_tsx = parse_file_structure(&tsx, Some("tsx"));
        assert!(
            out_tsx
                .symbols
                .iter()
                .any(|s| s.name == "SettingsProps" && s.kind == "interface")
        );
        assert!(
            out_tsx
                .symbols
                .iter()
                .any(|s| s.name == "SettingsPanel" && s.kind == "function")
        );

        // C++
        let cpp = dir.join("conn.cpp");
        std::fs::write(
            &cpp,
            "#include <string>\nclass DatabaseConnection {\npublic:\n    void connect() {}\n};\n",
        )
        .expect("write cpp");
        let out_cpp = parse_file_structure(&cpp, Some("cpp"));
        assert!(
            out_cpp
                .symbols
                .iter()
                .any(|s| s.name == "DatabaseConnection" && s.kind == "class")
        );
        assert!(
            out_cpp
                .relationships
                .iter()
                .any(|r| r.relationship_kind == "import" && r.target_name.contains("<string>"))
        );

        // SQL
        let sql = dir.join("schema.sql");
        std::fs::write(
            &sql,
            "CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY);\n",
        )
        .expect("write sql");
        let out_sql = parse_file_structure(&sql, Some("sql"));
        assert!(
            out_sql
                .symbols
                .iter()
                .any(|s| s.name == "users" && s.kind == "table")
        );

        // Invalid syntax must not panic
        let bad = dir.join("broken.rs");
        std::fs::write(&bad, "fn broken( { { { @@@").expect("write bad");
        let out_bad = parse_file_structure(&bad, Some("rs"));
        assert_eq!(out_bad.status, "ok");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_markdown_html_and_docx_structure() {
        let dir = fresh_temp_dir("findora_parse_docs");

        let md = dir.join("notes.md");
        std::fs::write(
            &md,
            "# TCP Congestion Control\n\nAIMD and slow start.\n\n```rust\nfn cwnd() {}\n```\n",
        )
        .expect("write md");
        let out_md = parse_file_structure(&md, Some("md"));
        assert_eq!(out_md.status, "ok");
        assert!(
            out_md
                .sections
                .iter()
                .any(|s| s.heading.as_deref() == Some("TCP Congestion Control"))
        );
        assert!(
            out_md
                .sections
                .iter()
                .any(|s| s.section_kind == "code_block")
        );

        let html = dir.join("index.html");
        std::fs::write(
            &html,
            "<html><head><title>Syllabus</title></head><body><h1>Subnetting</h1><p>CIDR blocks</p></body></html>",
        )
        .expect("write html");
        let out_html = parse_file_structure(&html, Some("html"));
        assert!(
            out_html
                .sections
                .iter()
                .any(|s| s.heading.as_deref() == Some("Subnetting"))
        );

        let docx = dir.join("doc.docx");
        {
            let file = std::fs::File::create(&docx).expect("create docx");
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("word/document.xml", SimpleFileOptions::default())
                .expect("start xml");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
                <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
                  <w:body>
                    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Architecture</w:t></w:r></w:p>
                    <w:p><w:r><w:t>Offline local search.</w:t></w:r></w:p>
                  </w:body>
                </w:document>"#,
            )
            .expect("write xml");
            zip.finish().expect("finish zip");
        }
        let out_docx = parse_file_structure(&docx, Some("docx"));
        assert_eq!(out_docx.status, "ok");
        assert!(
            out_docx
                .sections
                .iter()
                .any(|s| s.heading.as_deref() == Some("Architecture"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
