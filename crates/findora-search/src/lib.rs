//! Query parsing, metadata + FTS5 execution, and deterministic ranking for Findora.

use findora_common::{
    EntryType, FindoraError, MatchCategory, SearchFilters, SearchMode, SearchResponse, SearchResult,
};
use findora_storage::{Storage, StoredSearchHit, StructuredHitKind, VectorSearchHit};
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
    execute_hybrid_search(
        storage,
        raw_query,
        None,
        "",
        filters,
        SearchMode::KeywordOnly,
        limit,
    )
}

fn truncate_snippet(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let end = trimmed
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(trimmed.len());
    format!("{}…", trimmed[..end].trim_end())
}

fn abs_path_from_bytes(path_bytes: &[u8], root_path: &str, rel_path: &str) -> String {
    let p = Storage::path_from_bytes(path_bytes);
    if p.is_absolute() {
        p.to_string_lossy().into_owned()
    } else {
        Path::new(root_path)
            .join(rel_path)
            .to_string_lossy()
            .into_owned()
    }
}

/// Executes hybrid retrieval combining Phase 3 metadata/FTS5 with `sqlite-vec` cosine KNN
/// using Reciprocal Rank Fusion (RRF, k=60) and metadata-aware filename boosts.
pub fn execute_hybrid_search(
    storage: &Storage,
    raw_query: &str,
    query_vec: Option<&[f32]>,
    model_id: &str,
    filters: &SearchFilters,
    mode: SearchMode,
    limit: usize,
) -> Result<SearchResponse, FindoraError> {
    const RRF_K: f64 = 60.0;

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

    // 1. Keyword + Metadata stage
    let mut kw_ranked: Vec<SearchResult> = Vec::new();
    if mode != SearchMode::SemanticOnly {
        let mut merged: HashMap<i64, StoredSearchHit> = HashMap::new();
        if let Some(fts_expr) = build_fts_expression(&parsed) {
            for hit in storage.search_fts(&fts_expr, &parsed.filters, bounded_limit)? {
                merged.insert(hit.entry_id, hit);
            }
        }
        for hit in storage.search_metadata(&parsed.terms, &parsed.filters, bounded_limit)? {
            merged.entry(hit.entry_id).or_insert(hit);
        }

        kw_ranked = merged
            .into_values()
            .map(|hit| {
                let (match_category, match_reason, score) = classify_and_score(&hit, &parsed);
                let abs_path =
                    abs_path_from_bytes(&hit.path_bytes, &hit.root_path, &hit.relative_path);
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
                    structured: None,
                }
            })
            .collect();

        kw_ranked.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.modified_ts.cmp(&a.modified_ts))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.entry_id.cmp(&b.entry_id))
        });
    }

    // 2. Vector KNN stage (only when query_vec is provided and mode != KeywordOnly)
    let vec_hits: Vec<VectorSearchHit> = if mode != SearchMode::KeywordOnly
        && !parsed.terms.is_empty()
        && let Some(qvec) = query_vec
    {
        storage.search_vector_knn(qvec, &parsed.filters, model_id, bounded_limit)?
    } else {
        Vec::new()
    };

    // 3. Structured symbol, import, and document-section stage
    let struct_hits = if mode != SearchMode::SemanticOnly && !parsed.terms.is_empty() {
        storage.search_structured(&parsed.terms, &parsed.filters, bounded_limit)?
    } else {
        Vec::new()
    };

    if vec_hits.is_empty() && struct_hits.is_empty() {
        kw_ranked.truncate(bounded_limit);
        let total_hits = kw_ranked.len();
        return Ok(SearchResponse {
            results: kw_ranked,
            total_hits,
            query_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
        });
    }

    // 4. Reciprocal Rank Fusion (RRF) + structure & metadata-aware reranking
    let mut fused: HashMap<i64, SearchResult> = HashMap::new();

    for (idx, item) in kw_ranked.into_iter().enumerate() {
        let rank_kw = (idx + 1) as f64;
        let exact_boost = match item.match_category {
            MatchCategory::ExactFilename => 0.05,
            MatchCategory::FilenamePrefix => 0.025,
            MatchCategory::FilenameSubstring => 0.01,
            _ => 0.0,
        };
        let mut rrf_item = item;
        rrf_item.score = (1.0 / (RRF_K + rank_kw)) + exact_boost;
        fused.insert(rrf_item.entry_id, rrf_item);
    }

    for (idx, shit) in struct_hits.into_iter().enumerate() {
        let rank_s = (idx + 1) as f64;
        let (cat, boost, reason) = match shit.hit_kind {
            StructuredHitKind::SymbolExact => (
                MatchCategory::SymbolExact,
                0.06,
                format!(
                    "Exact {} match: {} (L{}–L{})",
                    shit.info.symbol_kind.as_deref().unwrap_or("symbol"),
                    shit.info.symbol_name.as_deref().unwrap_or(""),
                    shit.info.start_line.unwrap_or(1),
                    shit.info.end_line.unwrap_or(1)
                ),
            ),
            StructuredHitKind::SymbolSignature => (
                MatchCategory::SymbolSignature,
                0.035,
                format!(
                    "Symbol signature match: {} (L{}–L{})",
                    shit.info.symbol_name.as_deref().unwrap_or(""),
                    shit.info.start_line.unwrap_or(1),
                    shit.info.end_line.unwrap_or(1)
                ),
            ),
            StructuredHitKind::DocumentHeading => {
                let r = if let Some(page) = shit.info.page_number {
                    format!(
                        "Document page {page} heading: {}",
                        shit.info.section_heading.as_deref().unwrap_or("")
                    )
                } else {
                    format!(
                        "Document heading match: {}",
                        shit.info.section_heading.as_deref().unwrap_or("")
                    )
                };
                (MatchCategory::DocumentHeading, 0.03, r)
            }
            StructuredHitKind::ImportMatch => (
                MatchCategory::ImportMatch,
                0.025,
                format!(
                    "Imported/referenced module match: {}",
                    shit.info.symbol_name.as_deref().unwrap_or("")
                ),
            ),
        };
        let rrf_s = (1.0 / (RRF_K + rank_s)) + boost;

        if let Some(existing) = fused.get_mut(&shit.entry_id) {
            existing.score += rrf_s;
            if existing.structured.is_none() {
                existing.structured = Some(shit.info);
            }
            if !matches!(
                existing.match_category,
                MatchCategory::ExactFilename | MatchCategory::FilenamePrefix
            ) {
                existing.match_category = cat;
                existing.match_reason = reason;
            }
            if existing.snippet.is_none() && !shit.preview.is_empty() {
                existing.snippet = Some(truncate_snippet(&shit.preview, 180));
            }
        } else {
            let abs_path =
                abs_path_from_bytes(&shit.path_bytes, &shit.root_path, &shit.relative_path);
            fused.insert(
                shit.entry_id,
                SearchResult {
                    entry_id: shit.entry_id,
                    root_id: shit.root_id,
                    root_name: shit.root_name,
                    name: shit.name,
                    relative_path: shit.relative_path,
                    absolute_path: abs_path,
                    extension: shit.extension,
                    entry_type: shit.entry_type,
                    size_bytes: shit.size_bytes,
                    modified_ts: shit.modified_ts,
                    match_category: cat,
                    snippet: if shit.preview.is_empty() {
                        None
                    } else {
                        Some(truncate_snippet(&shit.preview, 180))
                    },
                    match_reason: reason,
                    score: rrf_s,
                    structured: Some(shit.info),
                },
            );
        }
    }

    for (idx, vhit) in vec_hits.into_iter().enumerate() {
        let rank_vec = (idx + 1) as f64;
        let rrf_vec = 1.0 / (RRF_K + rank_vec);
        let sim_bonus = vhit.cosine_similarity.max(0.0) * 0.01;

        if let Some(existing) = fused.get_mut(&vhit.entry_id) {
            existing.score += rrf_vec + sim_bonus;
            if !matches!(
                existing.match_category,
                MatchCategory::ExactFilename
                    | MatchCategory::FilenamePrefix
                    | MatchCategory::SymbolExact
            ) {
                existing.match_category = MatchCategory::Hybrid;
                existing.match_reason = format!(
                    "Combined keyword, structure, and semantic match (cosine {:.2})",
                    vhit.cosine_similarity
                );
            }
            if existing.snippet.is_none() {
                existing.snippet = Some(truncate_snippet(&vhit.chunk_text, 180));
            }
        } else {
            let abs_path =
                abs_path_from_bytes(&vhit.path_bytes, &vhit.root_path, &vhit.relative_path);
            fused.insert(
                vhit.entry_id,
                SearchResult {
                    entry_id: vhit.entry_id,
                    root_id: vhit.root_id,
                    root_name: vhit.root_name,
                    name: vhit.name,
                    relative_path: vhit.relative_path,
                    absolute_path: abs_path,
                    extension: vhit.extension,
                    entry_type: vhit.entry_type,
                    size_bytes: vhit.size_bytes,
                    modified_ts: vhit.modified_ts,
                    match_category: MatchCategory::Semantic,
                    snippet: Some(truncate_snippet(&vhit.chunk_text, 180)),
                    match_reason: format!(
                        "Semantic similarity (cosine {:.2})",
                        vhit.cosine_similarity
                    ),
                    score: rrf_vec + sim_bonus,
                    structured: None,
                },
            );
        }
    }

    let mut results: Vec<SearchResult> = fused.into_values().collect();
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

/// Stable cache key for repeated search queries, invalidated by `index_generation` or model changes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QueryCacheKey {
    pub normalized_query: String,
    pub mode: String,
    pub root_id: Option<i64>,
    pub extension: Option<String>,
    pub entry_type: Option<String>,
    pub limit: usize,
    pub index_generation: u64,
    pub model_id: String,
    pub model_dims: usize,
}

impl QueryCacheKey {
    #[must_use]
    pub fn from_params(
        query: &str,
        mode: SearchMode,
        filters: &SearchFilters,
        limit: usize,
        index_generation: u64,
        model_id: &str,
        model_dims: usize,
    ) -> Self {
        Self {
            normalized_query: query.trim().to_string(),
            mode: format!("{mode:?}"),
            root_id: filters.root_id,
            extension: filters
                .extension
                .as_deref()
                .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty()),
            entry_type: filters.entry_type.map(|t| t.as_str().to_string()),
            limit,
            index_generation,
            model_id: model_id.to_string(),
            model_dims,
        }
    }
}

/// Bounded LRU cache for search responses and query embeddings.
pub struct BoundedQueryCache {
    capacity: usize,
    order: std::collections::VecDeque<QueryCacheKey>,
    entries: HashMap<QueryCacheKey, SearchResponse>,
    vec_order: std::collections::VecDeque<(String, String, usize)>,
    vec_entries: HashMap<(String, String, usize), Vec<f32>>,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

impl BoundedQueryCache {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(8);
        Self {
            capacity: cap,
            order: std::collections::VecDeque::with_capacity(cap),
            entries: HashMap::with_capacity(cap),
            vec_order: std::collections::VecDeque::with_capacity(cap),
            vec_entries: HashMap::with_capacity(cap),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&mut self, key: &QueryCacheKey) -> Option<SearchResponse> {
        if let Some(resp) = self.entries.get(key).cloned() {
            self.hits += 1;
            self.order.retain(|k| k != key);
            self.order.push_back(key.clone());
            Some(resp)
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn insert(&mut self, key: QueryCacheKey, resp: SearchResponse) {
        if self.entries.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else if self.entries.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
            self.evictions += 1;
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, resp);
    }

    pub fn get_query_vec(
        &mut self,
        query: &str,
        model_id: &str,
        dims: usize,
    ) -> Option<Vec<f32>> {
        let k = (query.trim().to_string(), model_id.to_string(), dims);
        if let Some(v) = self.vec_entries.get(&k).cloned() {
            self.vec_order.retain(|x| x != &k);
            self.vec_order.push_back(k);
            Some(v)
        } else {
            None
        }
    }

    pub fn insert_query_vec(&mut self, query: &str, model_id: &str, dims: usize, vec: Vec<f32>) {
        let k = (query.trim().to_string(), model_id.to_string(), dims);
        if self.vec_entries.contains_key(&k) {
            self.vec_order.retain(|x| x != &k);
        } else if self.vec_entries.len() >= self.capacity
            && let Some(oldest) = self.vec_order.pop_front()
        {
            self.vec_entries.remove(&oldest);
        }
        self.vec_order.push_back(k.clone());
        self.vec_entries.insert(k, vec);
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
        self.vec_order.clear();
        self.vec_entries.clear();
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

    #[test]
    fn hybrid_rrf_fuses_keyword_and_semantic_and_falls_back_when_model_absent() {
        use findora_common::DEFAULT_MODEL_DIMS;
        use findora_storage::ChunkVectorInput;

        let mut db = Storage::open_in_memory().expect("open");
        let root = db
            .add_root("/tmp/root", b"/tmp/root", "root")
            .expect("root");
        let h = db.begin_scan(root.id).expect("begin");
        db.upsert_entries_batch(
            root.id,
            h.scan_gen,
            &[
                entry("rice_pos.md", "rice_pos.md", 200, 1000),
                entry("login.ts", "login.ts", 200, 2000),
            ],
        )
        .expect("upsert");
        db.finish_scan(root.id, h, RootStatus::Completed, 2, 0, 0, None)
            .expect("finish");

        let cands = db.entries_needing_extraction(root.id, 10).expect("cands");
        let mut q_vec = vec![0.0f32; DEFAULT_MODEL_DIMS];
        q_vec[0] = 1.0;
        let mut other_vec = vec![0.0f32; DEFAULT_MODEL_DIMS];
        other_vec[1] = 1.0;

        for c in cands {
            let (txt, vec) = if c.name == "rice_pos.md" {
                ("Client invoice and grain merchant billing ledger", &q_vec)
            } else {
                ("Supabase user sign-in flow", &other_vec)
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
            db.replace_entry_chunks_and_vectors(
                c.entry_id,
                root.id,
                "h1",
                "bge-small",
                DEFAULT_MODEL_DIMS,
                &[ChunkVectorInput {
                    chunk_index: 0,
                    start_char: 0,
                    end_char: txt.len(),
                    text_hash: "th".to_string(),
                    content_text: txt.to_string(),
                    embedding: vec.clone(),
                }],
            )
            .expect("vec");
        }

        // Semantic query with zero keyword overlap ("freelance rice shop")
        let sem = execute_hybrid_search(
            &db,
            "freelance rice shop",
            Some(&q_vec),
            "bge-small",
            &SearchFilters::default(),
            SearchMode::Hybrid,
            10,
        )
        .expect("hybrid");
        assert!(!sem.results.is_empty());
        assert_eq!(sem.results[0].name, "rice_pos.md");
        assert_eq!(sem.results[0].match_category, MatchCategory::Semantic);

        // Fallback when model is unavailable (query_vec = None)
        let fallback = execute_hybrid_search(
            &db,
            "Supabase",
            None,
            "bge-small",
            &SearchFilters::default(),
            SearchMode::Hybrid,
            10,
        )
        .expect("fallback");
        assert_eq!(fallback.results.len(), 1);
        assert_eq!(fallback.results[0].name, "login.ts");
    }

    #[test]
    fn bounded_query_cache_evicts_lru_and_invalidates_on_index_generation() {
        let mut cache = BoundedQueryCache::new(8);
        for i in 0..10 {
            let key = QueryCacheKey::from_params(
                &format!("q{i}"),
                SearchMode::Hybrid,
                &SearchFilters::default(),
                25,
                1,
                "bge",
                384,
            );
            cache.insert(
                key,
                SearchResponse {
                    results: Vec::new(),
                    total_hits: i,
                    query_time_ms: 1.0,
                },
            );
        }
        assert_eq!(cache.len(), 8);
        assert_eq!(cache.evictions, 2);

        // Generation 1 hit vs Generation 2 miss (never stale)
        let k_gen1 = QueryCacheKey::from_params(
            "q9",
            SearchMode::Hybrid,
            &SearchFilters::default(),
            25,
            1,
            "bge",
            384,
        );
        let k_gen2 = QueryCacheKey::from_params(
            "q9",
            SearchMode::Hybrid,
            &SearchFilters::default(),
            25,
            2,
            "bge",
            384,
        );
        assert!(cache.get(&k_gen1).is_some());
        assert!(cache.get(&k_gen2).is_none());
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
    }
}
