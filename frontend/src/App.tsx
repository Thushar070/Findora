import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export function App() {
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [status, setStatus] = useState("Phase 0 launcher shell");

  useEffect(() => {
    const focusInput = () => {
      inputRef.current?.focus();
    };
    focusInput();

    window.addEventListener("focus", focusInput);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        void invoke("hide_launcher").catch(() => {
          // Safe no-op when previewed outside Tauri runtime.
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);

    let unlistenShortcut: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;

    void listen<string>("shortcut-activated", () => {
      focusInput();
      setStatus("Activated via global shortcut");
    })
      .then((fn) => {
        unlistenShortcut = fn;
      })
      .catch(() => {});

    void listen<string>("shortcut-status", (event) => {
      setStatus(event.payload);
    })
      .then((fn) => {
        unlistenStatus = fn;
      })
      .catch(() => {});

    return () => {
      window.removeEventListener("focus", focusInput);
      window.removeEventListener("keydown", onKeyDown);
      unlistenShortcut?.();
      unlistenStatus?.();
    };
  }, []);

  return (
    <main style={{ fontFamily: "system-ui, sans-serif", padding: "1.5rem" }}>
      <h1 style={{ margin: "0 0 0.75rem 0", fontSize: "1.25rem" }}>Findora</h1>
      <input
        ref={inputRef}
        type="text"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        placeholder="Describe what you're looking for... (Esc to hide)"
        autoFocus
        style={{
          width: "100%",
          boxSizing: "border-box",
          padding: "0.65rem 0.75rem",
          fontSize: "1rem",
        }}
      />
      <p style={{ marginTop: "0.75rem", fontSize: "0.85rem", opacity: 0.75 }}>
        {status}
      </p>
    </main>
  );
}
