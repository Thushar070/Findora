//! Deterministic, context-preserving document and source-code chunking.

use findora_common::ChunkConfig;
use sha2::{Digest, Sha256};

/// A deterministic chunk produced from extracted document or source-code text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub chunk_index: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub text: String,
    pub text_hash: String,
}

/// Computes lowercase SHA-256 hex digest for `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Computes lowercase SHA-256 hex digest of a file using a bounded 64 KiB streaming buffer.
pub fn sha256_file_hex(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Returns true if `ext` corresponds to a source-code file.
#[must_use]
pub fn is_code_extension(ext: Option<&str>) -> bool {
    let Some(e) = ext else {
        return false;
    };
    matches!(
        e.trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str(),
        "rs" | "py"
            | "java"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "sql"
            | "sh"
            | "bash"
            | "zsh"
    )
}

fn find_split_byte(slice: &str, target_bytes: usize, is_code: bool) -> usize {
    if slice.len() <= target_bytes {
        return slice.len();
    }

    // Clamp to a valid UTF-8 boundary at or below `target_bytes`.
    let mut limit = target_bytes;
    while limit > 0 && !slice.is_char_boundary(limit) {
        limit -= 1;
    }
    let window = &slice[..limit];
    let min_keep = limit / 2;

    if is_code {
        for marker in [
            "\nfn ",
            "\npub fn ",
            "\ndef ",
            "\nclass ",
            "\nfunction ",
            "\nexport ",
            "\n\n",
        ] {
            if let Some(pos) = window.rfind(marker)
                && pos >= min_keep
            {
                return pos + 1;
            }
        }
    } else if let Some(pos) = window.rfind("\n\n")
        && pos >= min_keep
    {
        return pos + 2;
    }

    if let Some(pos) = window.rfind('\n')
        && pos >= min_keep
    {
        return pos + 1;
    }

    if let Some(pos) = window.rfind(|c: char| c.is_whitespace())
        && pos >= min_keep
    {
        return pos + 1;
    }

    limit.max(1)
}

/// Splits `text` into ordered, overlapping chunks with stable hashes and character offsets.
#[must_use]
pub fn chunk_document(text: &str, is_code: bool, cfg: &ChunkConfig) -> Vec<TextChunk> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let max_chars = cfg.chunk_chars.max(100);
    let overlap = cfg.overlap_chars.min(max_chars / 2);
    let min_chars = cfg.min_chunk_chars.min(max_chars / 2);

    let mut chunks: Vec<TextChunk> = Vec::new();
    let mut byte_start = 0usize;

    while byte_start < trimmed.len() {
        let rest = &trimmed[byte_start..];
        let approx_byte_limit = rest
            .char_indices()
            .nth(max_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());

        let split_rel = find_split_byte(rest, approx_byte_limit, is_code);
        let byte_end = (byte_start + split_rel).min(trimmed.len());
        let chunk_str = trimmed[byte_start..byte_end].trim();

        let char_start = trimmed[..byte_start].chars().count();
        let char_end = trimmed[..byte_end].chars().count();

        if !chunk_str.is_empty() {
            if chunk_str.chars().count() < min_chars
                && let Some(prev) = chunks.last_mut()
                && byte_end == trimmed.len()
            {
                let merged_text = format!("{} {}", prev.text, chunk_str);
                prev.end_char = char_end;
                prev.text_hash = sha256_hex(merged_text.as_bytes());
                prev.text = merged_text;
                break;
            }

            chunks.push(TextChunk {
                chunk_index: chunks.len(),
                start_char: char_start,
                end_char: char_end,
                text_hash: sha256_hex(chunk_str.as_bytes()),
                text: chunk_str.to_string(),
            });
        }

        if byte_end >= trimmed.len() {
            break;
        }

        // Advance with overlap, ensuring forward progress on every iteration.
        let chunk_chars = trimmed[byte_start..byte_end].chars().count();
        let step_chars = chunk_chars.saturating_sub(overlap).max(1);
        let next_rel = trimmed[byte_start..]
            .char_indices()
            .nth(step_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(trimmed.len() - byte_start);
        byte_start += next_rel.max(1);
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_short_documents_behave_cleanly() {
        let cfg = ChunkConfig::default();
        assert!(chunk_document("   \n\t ", false, &cfg).is_empty());

        let short = chunk_document("Short note.", false, &cfg);
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].chunk_index, 0);
        assert_eq!(short[0].text, "Short note.");
    }

    #[test]
    fn long_document_chunks_with_overlap_and_deterministic_hashes() {
        let cfg = ChunkConfig {
            chunk_chars: 120,
            overlap_chars: 30,
            min_chunk_chars: 20,
        };
        let text = "word ".repeat(80); // 400 chars
        let c1 = chunk_document(&text, false, &cfg);
        let c2 = chunk_document(&text, false, &cfg);
        assert!(c1.len() >= 3);
        assert_eq!(c1, c2);
        for (idx, ch) in c1.iter().enumerate() {
            assert_eq!(ch.chunk_index, idx);
            assert!(ch.end_char > ch.start_char);
        }
    }

    #[test]
    fn unicode_and_source_code_chunking_preserve_boundaries() {
        let cfg = ChunkConfig {
            chunk_chars: 120,
            overlap_chars: 20,
            min_chunk_chars: 15,
        };
        let code = format!(
            "fn alpha() {{\n    {}\n}}\n\nfn beta() {{\n    println!(\"héllo 🌍\");\n}}\n",
            "let x = 1;\n    ".repeat(10)
        );
        let chunks = chunk_document(&code, true, &cfg);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().any(|c| c.text.contains("héllo 🌍")));
    }
}
