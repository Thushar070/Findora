//! Query parsing, metadata + FTS5 execution, and deterministic ranking for Findora.

use findora_common::{
    EntryType, FindoraError, MatchCategory, SearchFilters, SearchResponse, SearchResult,
};
use findora_storage::{Storage, StoredSearchHit};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

/// Parsed search query combining text terms, phrases, and merged metadata filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    pub raw_text: String,
    pub terms: Vec<String>,
    pub phrases: Vec<String>,
    pub filters: SearchFilters,
}

impl ParsedQuery {
    /// Returns true if neither text terms, phrases, nor metadata filters were provided.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
            && self.phrases.is_empty()
            && self.filters.root_id.is_none()
            && self.filters.extension.is_none()
            && self.filters.entry_type.is_none()
            && self.filters.min_size_bytes.is_none()
            && self.filters.max_size_bytes.is_none()
            && self.filters.modified_after_ts.is_none()
    }
}

fn parse_size_spec(spec: &str) -> Option<(bool, i64)> {
    let s = spec.trim().to_ascii_lowercase();
    let (is_min, rest) = if let Some(r) = s.strip_prefix('>') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('<') {
        (false, r)
    } else {
        return None;
    };

    let (num_str, mult) = if let Some(n) = rest.strip_suffix("gb") {
        (n, 1024 * 1024 * 1024)
    } else if let Some(n) = rest.strip_suffix("mb") {
        (n, 1024 * 1024)
    } else if let Some(n) = rest.strip_suffix("kb") {
        (n, 1024)
    } else if let Some(n) = rest.strip_suffix('b') {
        (n, 1)
    } else {
        (rest, 1)
    };

    let num: i64 = num_str.trim().parse().ok()?;
    if num < 0 {
        return None;
    }
    Some((is_min, num.saturating_mul(mult)))
}

/// Parses a user query string into sanitized terms, phrases, and merged metadata filters.
#[must_use]
pub fn parse_query(raw: &str, base_filters: &SearchFilters) -> ParsedQuery {
    let mut filters = base_filters.clone();
    let mut terms = Vec::new();
    let mut phrases = Vec::new();
    let mut text_parts = Vec::new();

    let mut chars = raw.trim().chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut phrase = String::new();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                phrase.push(c);
            }
            let p_trim = phrase.trim().to_string();
            if !p_trim.is_empty() {
                text_parts.push(p_trim.clone());
                phrases.push(p_trim);
            }
            continue;
        }

        let mut token = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            token.push(c);
            chars.next();
        }

        if let Some(ext) = token.strip_prefix("ext:") {
            let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            if !clean.is_empty() && filters.extension.is_none() {
                filters.extension = Some(clean);
            }
            continue;
        }
        if let Some(kind) = token.strip_prefix("type:") {
            if filters.entry_type.is_none() {
                match kind.to_ascii_lowercase().as_str() {
                    "file" => filters.entry_type = Some(EntryType::File),
                    "dir" | "folder" => filters.entry_type = Some(EntryType::Directory),
                    _ => {}
                }
            }
            continue;
        }
        if let Some(sz) = token.strip_prefix("size:")
            && let Some((is_min, bytes)) = parse_size_spec(sz)
        {
            if is_min && filters.min_size_bytes.is_none() {
                filters.min_size_bytes = Some(bytes);
            } else if !is_min && filters.max_size_bytes.is_none() {
                filters.max_size_bytes = Some(bytes);
            }
            continue;
        }

        text_parts.push(token.clone());
        terms.push(token);
    }

    ParsedQuery {
        raw_text: text_parts.join(" "),
        terms,
        phrases,
        filters,
    }
}

/// Builds a safe SQLite FTS5 `MATCH` expression from parsed terms and phrases.
/// Never passes unsanitized FTS5 operators from untrusted user input.
#[must_use]
pub fn build_fts_expression(parsed: &ParsedQuery) -> Option<String> {
    let mut parts = Vec::new();

    for phrase in &parsed.phrases {
        let escaped = phrase.replace('"', "\"\"");
        if !escaped.is_empty() {
            parts.push(format!("\"{escaped}\""));
        }
    }

    for term in &parsed.terms {
        // Split on non-alphanumeric boundaries so punctuation like `c++` or `foo.rs`
        // tokenizes cleanly for unicode61 FTS5 without syntax errors.
        let sub_tokens: Vec<&str> = term
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .collect();
        for tok in sub_tokens {
            let escaped = tok.replace('"', "\"\"");
            if tok.len() >= 2 {
                parts.push(format!("\"{escaped}\"*"));
            } else {
                parts.push(format!("\"{escaped}\""));
            }
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" AND "))
    }
}

fn classify_and_score(hit: &StoredSearchHit, parsed: &ParsedQuery) -> (MatchCategory, String, f64) {
    let query_lower = parsed.raw_text.trim().to_ascii_lowercase();
    let name_lower = hit.name.to_ascii_lowercase();
    let rel_lower = hit.relative_path.to_ascii_lowercase();

    if !query_lower.is_empty() {
        if name_lower == query_lower {
            return (
                MatchCategory::ExactFilename,
                format!("Exact filename match for \"{}\"", hit.name),
                1000.0,
            );
        }
        if name_lower.starts_with(&query_lower) {
            return (
                MatchCategory::FilenamePrefix,
                format!("Filename starts with \"{}\"", parsed.raw_text),
                750.0,
            );
        }

        let all_terms_in_name = !parsed.terms.is_empty()
            && parsed
                .terms
                .iter()
                .all(|t| name_lower.contains(&t.to_ascii_lowercase()));
        if all_terms_in_name {
            return (
                MatchCategory::FilenameSubstring,
                "Filename contains all query terms".to_string(),
                500.0,
            );
        }

        let all_terms_in_rel = !parsed.terms.is_empty()
            && parsed
                .terms
                .iter()
                .all(|t| rel_lower.contains(&t.to_ascii_lowercase()));
        if all_terms_in_rel {
            return (
                MatchCategory::RelativePath,
                format!("Matched in relative path ({})", hit.relative_path),
                350.0,
            );
        }
    }

    if let Some(bm25) = hit.bm25_score {
        let boost = (-bm25).clamp(0.0, 100.0);
        let reason = if hit.snippet.is_some() {
            "Matched in extracted file content".to_string()
        } else {
            "Matched via full-text index".to_string()
        };
        return (MatchCategory::FullText, reason, 200.0 + boost);
    }

    (
        MatchCategory::MetadataFilter,
        "Matched metadata filter".to_string(),
        100.0,
    )
}

/// Executes a combined metadata and FTS5 search against `storage`.
pub fn execute_search(
    storage: &Storage,
    raw_query: &str,
    filters: &SearchFilters,
    limit: usize,
) -> Result<SearchResponse, FindoraError> {
    let t0 = Instant::now();
    let bounded_limit = limit.clamp(1, 200);
    let parsed = parse_query(raw_query, filters);

    if parsed.is_empty() {
        return Ok(SearchResponse {
            results: Vec::new(),
            total_hits: 0,
            query_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
        });
    }

    let mut merged: HashMap<i64, StoredSearchHit> = HashMap::new();

    if let Some(fts_expr) = build_fts_expression(&parsed) {
        let fts_hits = storage.search_fts(&fts_expr, &parsed.filters, bounded_limit)?;
        for hit in fts_hits {
            merged.insert(hit.entry_id, hit);
        }
    }

    let meta_hits = storage.search_metadata(&parsed.terms, &parsed.filters, bounded_limit)?;
    for hit in meta_hits {
        merged.entry(hit.entry_id).or_insert(hit);
    }

    let mut results: Vec<SearchResult> = merged
        .into_values()
        .map(|hit| {
            let (match_category, match_reason, score) = classify_and_score(&hit, &parsed);
            let abs_path = if Path::new(&hit.path_bytes_str_or_fallback()).is_absolute() {
                Storage::path_from_bytes(&hit.path_bytes)
                    .to_string_lossy()
                    .into_owned()
            } else {
                Path::new(&hit.root_path)
                    .join(&hit.relative_path)
                    .to_string_lossy()
                    .into_owned()
            };

            SearchResult {
                entry_id: hit.entry_id,
                root_id: hit.root_id,
                root_name: hit.root_name,
                name: hit.name,
                relative_path: hit.relative_path,
                absolute_path: abs_path,
                extension: hit.extension,
                entry_type: hit.entry_type,
                size_bytes: hit.size_bytes,
                modified_ts: hit.modified_ts,
                match_category,
                snippet: hit.snippet,
                match_reason,
                score,
            }
        })
        .collect();

    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.modified_ts.cmp(&a.modified_ts))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.entry_id.cmp(&b.entry_id))
    });
    results.truncate(bounded_limit);

    let total_hits = results.len();
    Ok(SearchResponse {
        results,
        total_hits,
        query_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

trait PathBytesExt {
    fn path_bytes_str_or_fallback(&self) -> String;
}

impl PathBytesExt for StoredSearchHit {
    fn path_bytes_str_or_fallback(&self) -> String {
        Storage::path_from_bytes(&self.path_bytes)
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use findora_common::RootStatus;
    use findora_storage::{DiscoveredEntry, ExtractionStatus};

    fn entry(rel: &str, name: &str, size: i64, mtime: i64) -> DiscoveredEntry {
        DiscoveredEntry {
            relative_path: rel.to_string(),
            path_bytes: format!("/tmp/root/{rel}").into_bytes(),
            parent_rel_path: String::new(),
            name: name.to_string(),
            extension: Path::new(name)
                .extension()
                .map(|e| e.to_string_lossy().into_owned()),
            entry_type: EntryType::File,
            size_bytes: size,
            modified_ts: Some(mtime),
            created_ts: None,
            inode: Some(1),
            device_id: Some(1),
        }
    }

    #[test]
    fn query_parser_handles_phrases_filters_and_special_chars() {
        let parsed = parse_query(
            "ext:pdf size:>1mb \"computer networks\" C++ (draft)",
            &SearchFilters::default(),
        );
        assert_eq!(parsed.filters.extension.as_deref(), Some("pdf"));
        assert_eq!(parsed.filters.min_size_bytes, Some(1024 * 1024));
        assert_eq!(parsed.phrases, vec!["computer networks"]);
        let fts = build_fts_expression(&parsed).expect("fts expr");
        assert!(fts.contains("\"computer networks\""));
        assert!(fts.contains("\"C\""));
        assert!(fts.contains("\"draft\"*"));
    }

    #[test]
    fn ranking_prioritizes_exact_filename_then_prefix_then_content() {
        let mut db = Storage::open_in_memory().expect("open");
        let root = db
            .add_root("/tmp/root", b"/tmp/root", "root")
            .expect("root");
        let h = db.begin_scan(root.id).expect("begin");
        db.upsert_entries_batch(
            root.id,
            h.scan_gen,
            &[
                entry("docs/notes.txt", "notes.txt", 100, 1000),
                entry("docs/syllabus.pdf", "syllabus.pdf", 2000, 2000),
                entry("docs/syllabus_2026.md", "syllabus_2026.md", 500, 3000),
            ],
        )
        .expect("upsert");
        db.finish_scan(root.id, h, RootStatus::Completed, 3, 0, 0, None)
            .expect("finish");

        let cands = db.entries_needing_extraction(root.id, 10).expect("cands");
        for c in cands {
            let txt = if c.name == "notes.txt" {
                "computer networks syllabus overview"
            } else {
                "other content"
            };
            db.store_extraction_result(
                c.entry_id,
                root.id,
                ExtractionStatus::Ok,
                Some(txt),
                c.size_bytes,
                c.modified_ts,
                None,
            )
            .expect("store");
        }

        let res = execute_search(&db, "syllabus", &SearchFilters::default(), 10).expect("search");
        assert_eq!(res.results.len(), 3);
        assert_eq!(res.results[0].name, "syllabus_2026.md"); // prefix match (newer mtime)
        assert_eq!(res.results[1].name, "syllabus.pdf"); // prefix match
        assert_eq!(res.results[2].name, "notes.txt"); // content match

        // Exact filename match on "syllabus.pdf"
        let exact =
            execute_search(&db, "syllabus.pdf", &SearchFilters::default(), 10).expect("exact");
        assert_eq!(exact.results[0].name, "syllabus.pdf");
        assert_eq!(
            exact.results[0].match_category,
            MatchCategory::ExactFilename
        );

        // Metadata-only filter query
        let pdfs = execute_search(
            &db,
            "",
            &SearchFilters {
                extension: Some("pdf".to_string()),
                ..Default::default()
            },
            10,
        )
        .expect("pdfs");
        assert_eq!(pdfs.results.len(), 1);
        assert_eq!(pdfs.results[0].name, "syllabus.pdf");
    }
}
