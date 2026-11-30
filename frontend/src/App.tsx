import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  LauncherSettings,
  LauncherStatePayload,
  ShortcutStatus,
} from "./types";

const DEFAULT_SETTINGS: LauncherSettings = {
  shortcut: "CTRL+SHIFT+space",
  start_hidden: false,
  hide_on_blur: false,
};

interface QuickAction {
  id: string;
  label: string;
  hint: string;
  run: () => void;
}

export function App() {
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [view, setView] = useState<"launcher" | "settings">("launcher");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [settings, setSettings] = useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [draftSettings, setDraftSettings] =
    useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [shortcutStatus, setShortcutStatus] = useState<ShortcutStatus>({
    kind: "registering",
  });
  const [feedback, setFeedback] = useState<string | null>(null);

  const focusSearch = useCallback(() => {
    requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
  }, []);

  const hideLauncher = useCallback(() => {
    void invoke("hide_launcher").catch(() => {
      // Safe no-op when previewed outside Tauri runtime.
    });
  }, []);

  const retryShortcut = useCallback(() => {
    setFeedback(null);
    void invoke("retry_shortcut_registration").catch((err: unknown) => {
      setFeedback(`Retry failed: ${String(err)}`);
    });
  }, []);

  const quickActions: QuickAction[] = useMemo(
    () => [
      {
        id: "settings",
        label: "Launcher Settings & Shortcut Setup",
        hint: "Ctrl+,",
        run: () => {
          setDraftSettings(settings);
          setView("settings");
        },
      },
      {
        id: "retry",
        label: "Re-register Wayland Global Shortcut",
        hint: settings.shortcut,
        run: retryShortcut,
      },
      {
        id: "hide",
        label: "Dismiss Launcher",
        hint: "Esc",
        run: hideLauncher,
      },
    ],
    [hideLauncher, retryShortcut, settings]
  );

  useEffect(() => {
    focusSearch();

    void invoke<LauncherStatePayload>("get_launcher_state")
      .then((payload) => {
        setSettings(payload.settings);
        setDraftSettings(payload.settings);
        setShortcutStatus(payload.shortcut_status);
      })
      .catch(() => {
        // Browser preview fallback.
      });

    const onWindowFocus = () => {
      focusSearch();
    };
    window.addEventListener("focus", onWindowFocus);

    let unlistenActivated: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;

    void listen<string>("shortcut-activated", () => {
      setView("launcher");
      focusSearch();
    })
      .then((fn) => {
        unlistenActivated = fn;
      })
      .catch(() => {});

    void listen<ShortcutStatus>("shortcut-status", (event) => {
      setShortcutStatus(event.payload);
    })
      .then((fn) => {
        unlistenStatus = fn;
      })
      .catch(() => {});

    return () => {
      window.removeEventListener("focus", onWindowFocus);
      unlistenActivated?.();
      unlistenStatus?.();
    };
  }, [focusSearch]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        setView((prev) => {
          if (prev === "launcher") {
            setDraftSettings(settings);
            return "settings";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (view === "settings") {
          setView("launcher");
          focusSearch();
        } else {
          hideLauncher();
        }
        return;
      }

      if (view !== "launcher") {
        return;
      }

      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedIndex((prev) => (prev + 1) % quickActions.length);
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedIndex(
          (prev) => (prev - 1 + quickActions.length) % quickActions.length
        );
      } else if (event.key === "Enter" && query.trim().length === 0) {
        event.preventDefault();
        quickActions[selectedIndex]?.run();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [focusSearch, hideLauncher, query, quickActions, selectedIndex, settings, view]);

  const handleSaveSettings = (event: React.FormEvent) => {
    event.preventDefault();
    setFeedback(null);
    void invoke<LauncherSettings>("update_settings", {
      newSettings: draftSettings,
    })
      .then((saved) => {
        setSettings(saved);
        setDraftSettings(saved);
        setFeedback("Settings saved.");
      })
      .catch((err: unknown) => {
        setFeedback(`Failed to save settings: ${String(err)}`);
      });
  };

  return (
    <div className="launcher-shell">
      <header className="search-bar">
        <input
          ref={inputRef}
          className="search-input"
          type="text"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            if (view !== "launcher") {
              setView("launcher");
            }
          }}
          placeholder="Describe what you're looking for..."
          aria-label="Search query"
          autoFocus
        />
        <button
          type="button"
          className="icon-btn"
          onClick={() => {
            if (view === "launcher") {
              setDraftSettings(settings);
              setView("settings");
            } else {
              setView("launcher");
              focusSearch();
            }
          }}
        >
          {view === "launcher" ? "Settings" : "Back"}
        </button>
      </header>

      <main className="launcher-body">
        {view === "launcher" ? (
          <>
            {query.trim().length > 0 ? (
              <div className="notice-box">
                <strong>Offline Search Ready in Phases 2–4:</strong> Findora
                Phase 1 provides the global launcher shell. Directory indexing,
                full-text search, and local semantic retrieval are not enabled
                yet.
              </div>
            ) : null}

            {shortcutStatus.kind === "unavailable" ? (
              <div className="notice-box">
                <strong>Wayland Global Shortcut Unavailable:</strong>{" "}
                {shortcutStatus.reason}. You can configure a manual KDE System
                Settings shortcut running <code>findora-desktop --activate</code>
                .
              </div>
            ) : null}

            <ul className="action-list" aria-label="Launcher actions">
              {quickActions.map((action, index) => (
                <li
                  key={action.id}
                  className={`action-item${index === selectedIndex ? " selected" : ""}`}
                  onClick={action.run}
                >
                  <span>{action.label}</span>
                  <span className="action-hint">{action.hint}</span>
                </li>
              ))}
            </ul>
          </>
        ) : (
          <form className="settings-form" onSubmit={handleSaveSettings}>
            <label className="field">
              <span>Global Shortcut Trigger (XDG Portal format)</span>
              <input
                type="text"
                value={draftSettings.shortcut}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    shortcut: e.target.value,
                  })
                }
              />
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draftSettings.start_hidden}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    start_hidden: e.target.checked,
                  })
                }
              />
              <span>Start launcher hidden in background</span>
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draftSettings.hide_on_blur}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    hide_on_blur: e.target.checked,
                  })
                }
              />
              <span>Hide launcher when window loses focus</span>
            </label>

            <div className="settings-actions">
              <button type="submit" className="primary-btn">
                Save Settings
              </button>
              <button
                type="button"
                className="icon-btn"
                onClick={retryShortcut}
              >
                Retry Portal Registration
              </button>
            </div>

            {feedback ? <div className="notice-box">{feedback}</div> : null}

            <div className="notice-box">
              <strong>Manual KDE Shortcut Fallback:</strong> In KDE System
              Settings → Shortcuts → Add Command, bind your shortcut to{" "}
              <code>findora-desktop --activate</code> to summon the existing
              instance without spawning duplicate windows.
            </div>
          </form>
        )}
      </main>

      <footer className="status-bar">
        <span>
          <span className={`status-dot ${shortcutStatus.kind}`} />
          {shortcutStatus.kind === "connected"
            ? `Shortcut active: ${shortcutStatus.trigger}`
            : shortcutStatus.kind === "registering"
              ? "Registering Wayland shortcut..."
              : "Shortcut unavailable (manual fallback ready)"}
        </span>
        <span>Offline • Esc hide • ↑↓ navigate • Ctrl+, settings</span>
      </footer>
    </div>
  );
}
