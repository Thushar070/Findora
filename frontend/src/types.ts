export type ShortcutStatus =
  | { kind: "registering" }
  | { kind: "connected"; trigger: string }
  | { kind: "unavailable"; reason: string };

export interface LauncherSettings {
  shortcut: string;
  start_hidden: boolean;
  hide_on_blur: boolean;
}

export interface LauncherStatePayload {
  settings: LauncherSettings;
  shortcut_status: ShortcutStatus;
}
