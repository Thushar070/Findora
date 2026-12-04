export type ShortcutStatus =
  | { kind: "disabled" }
  | { kind: "registering" }
  | { kind: "connected"; trigger: string }
  | { kind: "unavailable"; reason: string };

export interface CacheStats {
  metadata_hits: number;
  metadata_misses: number;
  extraction_hits: number;
  extraction_misses: number;
  embedding_hits: number;
  embedding_misses: number;
  query_hits: number;
  query_misses: number;
  query_evictions: number;
  extraction_cache_rows: number;
  extraction_cache_bytes: number;
  embedding_cache_rows: number;
  embedding_cache_bytes: number;
  query_cache_entries: number;
  index_generation: number;
}

export type ExclusionRuleType =
  | "exact_path"
  | "file_name"
  | "dir_name"
  | "extension"
  | "glob";

export interface ExclusionRule {
  id: string;
  enabled: boolean;
  rule_type: ExclusionRuleType;
  pattern: string;
  case_sensitive: boolean;
  description: string | null;
}

export interface ExclusionConfig {
  excluded_dirs: string[];
  excluded_files: string[];
  excluded_extensions: string[];
  excluded_prefixes: string[];
  rules: ExclusionRule[];
}

export type ModelPooling = "auto" | "cls" | "mean";

export interface ModelProfile {
  model_id: string;
  model_dir: string | null;
  expected_sha256: string | null;
  pooling: ModelPooling;
  normalize: boolean;
  query_prefix: string | null;
  max_length: number;
}

export interface SwitchModelResponse {
  status: ModelStatus;
  needs_reembed: boolean;
}

export interface ChunkConfig {
  chunk_chars: number;
  overlap_chars: number;
  min_chunk_chars: number;
}

export type ThemePreference = "system" | "dark" | "light";

export interface LauncherSettings {
  shortcut_enabled: boolean;
  shortcut: string;
  start_hidden: boolean;
  hide_on_blur: boolean;
  hide_after_open: boolean;
  default_search_mode: SearchMode;
  search_result_limit: number;
  theme: ThemePreference;
  onboarding_completed: boolean;
  exclusions: ExclusionConfig;
  model_dir: string | null;
  expected_model_sha256: string | null;
  model_profile: ModelProfile;
  embedding_batch_size: number;
  chunk_config: ChunkConfig;
  monitoring_enabled: boolean;
  debounce_ms: number;
}

export type RootStatus =
  | "idle"
  | "scanning"
  | "paused"
  | "completed"
  | "failed";

export interface RootSummary {
  id: number;
  path: string;
  display_name: string;
  status: RootStatus;
  paused: boolean;
  last_scan_at: number | null;
  file_count: number;
  dir_count: number;
  last_error: string | null;
}

export interface ScanProgressEvent {
  root_id: number;
  status: RootStatus;
  files_discovered: number;
  dirs_discovered: number;
  errors_count: number;
  message: string | null;
}

export type EntryType = "file" | "directory" | "symlink";

export interface SearchFilters {
  root_id: number | null;
  extension: string | null;
  entry_type: EntryType | null;
  min_size_bytes: number | null;
  max_size_bytes: number | null;
  modified_after_ts: number | null;
}

export type SearchMode = "hybrid" | "keyword_only" | "semantic_only";

export type MatchCategory =
  | "exact_filename"
  | "filename_prefix"
  | "filename_substring"
  | "relative_path"
  | "symbol_exact"
  | "symbol_signature"
  | "document_heading"
  | "import_match"
  | "full_text"
  | "semantic"
  | "hybrid"
  | "metadata_filter";

export interface StructuredMatchInfo {
  symbol_name: string | null;
  symbol_kind: string | null;
  language: string | null;
  signature: string | null;
  start_line: number | null;
  end_line: number | null;
  section_heading: string | null;
  page_number: number | null;
}

export interface SearchResult {
  entry_id: number;
  root_id: number;
  root_name: string;
  name: string;
  relative_path: string;
  absolute_path: string;
  extension: string | null;
  entry_type: EntryType;
  size_bytes: number;
  modified_ts: number | null;
  match_category: MatchCategory;
  snippet: string | null;
  match_reason: string;
  score: number;
  structured: StructuredMatchInfo | null;
}

export interface SearchResponse {
  results: SearchResult[];
  total_hits: number;
  query_time_ms: number;
}

export interface ModelStatus {
  installed: boolean;
  loaded: boolean;
  model_id: string;
  model_version: string;
  dimensions: number;
  model_dir: string;
  verified: boolean;
  sha256: string | null;
  license: string;
  error: string | null;
}

export interface EmbeddingProgressEvent {
  status: string;
  files_processed: number;
  chunks_embedded: number;
  errors_count: number;
  message: string | null;
}

export interface EmbeddingIndexStats {
  total_chunks: number;
  total_vectors: number;
  embedded_files: number;
  pending_files: number;
}

export interface RootSyncStatus {
  root_id: number;
  watch_active: boolean;
  watched_dirs: number;
  pending_events: number;
  processing_files: number;
  overflow_count: number;
  last_sync_at: number | null;
  last_reconcile_at: number | null;
  needs_reconcile: boolean;
  last_error: string | null;
}

export interface SyncStatusPayload {
  monitoring_enabled: boolean;
  roots: RootSyncStatus[];
}

export interface LauncherStatePayload {
  settings: LauncherSettings;
  shortcut_status: ShortcutStatus;
  roots: RootSummary[];
  model_status: ModelStatus;
  embedding_stats: EmbeddingIndexStats;
  sync_status: SyncStatusPayload;
}
