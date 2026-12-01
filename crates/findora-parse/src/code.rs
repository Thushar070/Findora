//! Tree-sitter source-code AST symbol & relationship extraction.

use findora_storage::{RelationshipInput, SymbolInput};
use tree_sitter::{Language, Node, Parser};

const MAX_AST_NODES: usize = 50_000;
const MAX_SIG_CHARS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeLanguage {
    Rust,
    Python,
    Java,
    JavaScript,
    TypeScript,
    Tsx,
    C,
    Cpp,
    Html,
    Css,
    Sql,
}

impl CodeLanguage {
    #[must_use]
    pub fn from_extension(ext: Option<&str>) -> Option<Self> {
        let lower = ext?.trim().trim_start_matches('.').to_ascii_lowercase();
        match lower.as_str() {
            "rs" => Some(Self::Rust),
            "py" => Some(Self::Python),
            "java" => Some(Self::Java),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "ts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "c" | "h" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "hpp" | "hh" => Some(Self::Cpp),
            "html" | "htm" => Some(Self::Html),
            "css" => Some(Self::Css),
            "sql" => Some(Self::Sql),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Java => "java",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Html => "html",
            Self::Css => "css",
            Self::Sql => "sql",
        }
    }

    fn ts_language(self) -> Option<Language> {
        match self {
            Self::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
            Self::Python => Some(tree_sitter_python::LANGUAGE.into()),
            Self::Java => Some(tree_sitter_java::LANGUAGE.into()),
            Self::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
            Self::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
            Self::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
            Self::C => Some(tree_sitter_c::LANGUAGE.into()),
            Self::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
            Self::Html => Some(tree_sitter_html::LANGUAGE.into()),
            Self::Css => Some(tree_sitter_css::LANGUAGE.into()),
            Self::Sql => None,
        }
    }
}

fn node_text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn compact_signature(raw: &str) -> String {
    let header = raw
        .split('{')
        .next()
        .unwrap_or(raw)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if header.chars().count() <= MAX_SIG_CHARS {
        header
    } else {
        let end = header
            .char_indices()
            .nth(MAX_SIG_CHARS)
            .map(|(i, _)| i)
            .unwrap_or(header.len());
        format!("{}…", &header[..end])
    }
}

fn find_child_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    if let Some(n) = node.child_by_field_name("name") {
        let t = node_text(n, src).trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(decl) = node.child_by_field_name("declarator") {
        return find_child_name(decl, src).or_else(|| {
            let t = node_text(decl, src).trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        });
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "identifier" | "type_identifier" | "property_identifier" | "field_identifier"
        ) {
            let t = node_text(child, src).trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn extract_doc_comment(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut comments = Vec::new();
    let mut prev = node.prev_sibling();
    while let Some(p) = prev {
        if matches!(p.kind(), "line_comment" | "block_comment" | "comment") {
            let txt = node_text(p, src).trim();
            if !txt.is_empty() {
                comments.push(txt.to_string());
            }
            prev = p.prev_sibling();
        } else {
            break;
        }
    }
    if comments.is_empty() {
        None
    } else {
        comments.reverse();
        Some(comments.join("\n"))
    }
}

fn extract_visibility(raw_sig: &str) -> Option<String> {
    let trimmed = raw_sig.trim_start();
    for kw in [
        "pub(crate)",
        "pub(super)",
        "pub",
        "public",
        "private",
        "protected",
        "export",
    ] {
        if trimmed.starts_with(kw) {
            return Some(kw.to_string());
        }
    }
    None
}

fn classify_symbol_kind(node_kind: &str, has_parent: bool) -> Option<&'static str> {
    match node_kind {
        "function_item" | "function_definition" | "function_declaration" => {
            if has_parent {
                Some("method")
            } else {
                Some("function")
            }
        }
        "method_declaration" | "method_definition" => Some("method"),
        "constructor_declaration" => Some("constructor"),
        "class_declaration" | "class_definition" | "class_specifier" => Some("class"),
        "interface_declaration" => Some("interface"),
        "struct_item" | "struct_specifier" => Some("struct"),
        "enum_item" | "enum_declaration" | "enum_specifier" => Some("enum"),
        "trait_item" => Some("trait"),
        "mod_item" | "module" | "namespace_definition" => Some("module"),
        "type_item" | "type_alias_declaration" => Some("type_alias"),
        "const_item" => Some("constant"),
        _ => None,
    }
}

fn is_import_node(node_kind: &str) -> bool {
    matches!(
        node_kind,
        "use_declaration"
            | "import_statement"
            | "import_from_statement"
            | "import_declaration"
            | "preproc_include"
    )
}

fn is_call_node(node_kind: &str) -> bool {
    matches!(node_kind, "call_expression" | "call" | "method_invocation")
}

/// Parses source code into symbols and syntactic relationships.
pub fn parse_source_code(
    lang: CodeLanguage,
    source: &str,
) -> Result<(Vec<SymbolInput>, Vec<RelationshipInput>), String> {
    if lang == CodeLanguage::Sql {
        return Ok(parse_sql_statements(source));
    }

    let ts_lang = lang
        .ts_language()
        .ok_or_else(|| format!("no tree-sitter grammar for {}", lang.as_str()))?;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_lang)
        .map_err(|e| format!("failed setting tree-sitter language: {e}"))?;

    let tree = parser
        .parse(source, None)
        .ok_or_else(|| "tree-sitter parse returned None".to_string())?;

    let src_bytes = source.as_bytes();
    let mut symbols = Vec::new();
    let mut relationships = Vec::new();
    let mut visited = 0usize;

    walk_ast(
        tree.root_node(),
        src_bytes,
        lang,
        None,
        &mut visited,
        &mut symbols,
        &mut relationships,
    );

    Ok((symbols, relationships))
}

fn walk_ast(
    node: Node<'_>,
    src: &[u8],
    lang: CodeLanguage,
    parent_symbol: Option<&str>,
    visited: &mut usize,
    symbols: &mut Vec<SymbolInput>,
    relationships: &mut Vec<RelationshipInput>,
) {
    *visited += 1;
    if *visited > MAX_AST_NODES {
        return;
    }

    let kind = node.kind();
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    let mut next_parent = parent_symbol.map(str::to_string);

    if is_import_node(kind) {
        let raw = compact_signature(node_text(node, src));
        if !raw.is_empty() {
            relationships.push(RelationshipInput {
                source_symbol: parent_symbol.map(str::to_string),
                relationship_kind: "import".to_string(),
                target_name: raw,
                alias: None,
                inferred: false,
                start_line,
            });
        }
    } else if is_call_node(kind) {
        if let Some(callee) = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
        {
            let target = node_text(callee, src).trim();
            if !target.is_empty() && target.len() <= 120 {
                relationships.push(RelationshipInput {
                    source_symbol: parent_symbol.map(str::to_string),
                    relationship_kind: "call".to_string(),
                    target_name: target.to_string(),
                    alias: None,
                    inferred: false,
                    start_line,
                });
            }
        }
    } else if let Some(sym_kind) = classify_symbol_kind(kind, parent_symbol.is_some())
        && let Some(name) = find_child_name(node, src)
    {
        let raw = node_text(node, src);
        let sig = compact_signature(raw);
        let vis = extract_visibility(raw);
        let doc = extract_doc_comment(node, src);

        // Extract class inheritance / interfaces where present
        if matches!(sym_kind, "class" | "interface") {
            for field in [
                "superclass",
                "interfaces",
                "super_interfaces",
                "superclasses",
            ] {
                if let Some(sup) = node.child_by_field_name(field) {
                    let target = compact_signature(node_text(sup, src));
                    if !target.is_empty() {
                        relationships.push(RelationshipInput {
                            source_symbol: Some(name.clone()),
                            relationship_kind: "inherits".to_string(),
                            target_name: target,
                            alias: None,
                            inferred: false,
                            start_line,
                        });
                    }
                }
            }
        }

        symbols.push(SymbolInput {
            name: name.clone(),
            kind: sym_kind.to_string(),
            language: lang.as_str().to_string(),
            parent_symbol: parent_symbol.map(str::to_string),
            signature: Some(sig),
            visibility: vis,
            doc_comment: doc,
            start_line,
            end_line,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
        });

        if matches!(
            sym_kind,
            "class" | "interface" | "struct" | "trait" | "module"
        ) {
            next_parent = Some(name);
        }
    } else if kind == "impl_item" {
        if let Some(ty) = node.child_by_field_name("type") {
            let ty_name = node_text(ty, src).trim().to_string();
            if !ty_name.is_empty() {
                if let Some(tr) = node.child_by_field_name("trait") {
                    relationships.push(RelationshipInput {
                        source_symbol: Some(ty_name.clone()),
                        relationship_kind: "implements".to_string(),
                        target_name: node_text(tr, src).trim().to_string(),
                        alias: None,
                        inferred: false,
                        start_line,
                    });
                }
                next_parent = Some(ty_name);
            }
        }
    } else if kind == "lexical_declaration" || kind == "variable_declaration" {
        // Capture top-level arrow-function / component constants (e.g. React `const App = () => ...`)
        let raw = node_text(node, src);
        if raw.contains("=>")
            && let Some(name) = find_first_declarator_name(node, src)
        {
            symbols.push(SymbolInput {
                name: name.clone(),
                kind: "function".to_string(),
                language: lang.as_str().to_string(),
                parent_symbol: parent_symbol.map(str::to_string),
                signature: Some(compact_signature(raw)),
                visibility: extract_visibility(raw),
                doc_comment: extract_doc_comment(node, src),
                start_line,
                end_line,
                start_byte: node.start_byte(),
                end_byte: node.end_byte(),
            });
            next_parent = Some(name);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_ast(
            child,
            src,
            lang,
            next_parent.as_deref(),
            visited,
            symbols,
            relationships,
        );
    }
}

fn find_first_declarator_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "variable_declarator" {
            return find_child_name(child, src);
        }
    }
    None
}

fn parse_sql_statements(source: &str) -> (Vec<SymbolInput>, Vec<RelationshipInput>) {
    let mut symbols = Vec::new();
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        for (kw, kind) in [
            ("CREATE TABLE ", "table"),
            ("CREATE VIRTUAL TABLE ", "table"),
            ("CREATE VIEW ", "view"),
            ("CREATE INDEX ", "index"),
            ("CREATE FUNCTION ", "function"),
        ] {
            if upper.starts_with(kw) {
                let rest = &trimmed[kw.len()..];
                let clean = rest
                    .trim_start_matches("IF NOT EXISTS ")
                    .trim_start_matches("if not exists ");
                if let Some(name) = clean
                    .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
                    .find(|s| !s.is_empty())
                {
                    symbols.push(SymbolInput {
                        name: name.to_string(),
                        kind: kind.to_string(),
                        language: "sql".to_string(),
                        parent_symbol: None,
                        signature: Some(compact_signature(trimmed)),
                        visibility: None,
                        doc_comment: None,
                        start_line: idx + 1,
                        end_line: idx + 1,
                        start_byte: 0,
                        end_byte: trimmed.len(),
                    });
                }
                break;
            }
        }
    }
    (symbols, Vec::new())
}
