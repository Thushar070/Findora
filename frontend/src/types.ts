export type ShortcutStatus =
  | { kind: "registering" }
  | { kind: "connected"; trigger: string }
  | { kind: "unavailable"; reason: string };

export interface ExclusionConfig {
  excluded_dirs: string[];
  excluded_files: string[];
  excluded_extensions: string[];
  excluded_prefixes: string[];
}

export interface LauncherSettings {
  shortcut: string;
  start_hidden: boolean;
  hide_on_blur: boolean;
  exclusions: ExclusionConfig;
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

export type MatchCategory =
  | "exact_filename"
  | "filename_prefix"
  | "filename_substring"
  | "relative_path"
  | "full_text"
  | "metadata_filter";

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
}

export interface SearchResponse {
  results: SearchResult[];
  total_hits: number;
  query_time_ms: number;
}

export interface LauncherStatePayload {
  settings: LauncherSettings;
  shortcut_status: ShortcutStatus;
  roots: RootSummary[];
}
