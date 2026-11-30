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

export interface LauncherStatePayload {
  settings: LauncherSettings;
  shortcut_status: ShortcutStatus;
  roots: RootSummary[];
}
