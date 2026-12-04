import { useMemo, useState } from "react";

interface GuideChapter {
  id: string;
  title: string;
  summary: string;
  sections: { heading: string; body: string[] }[];
}

const CHAPTERS: GuideChapter[] = [
  {
    id: "what",
    title: "1. What Findora Does",
    summary: "Offline search across the folders you choose.",
    sections: [
      {
        heading: "How Findora works",
        body: [
          "Findora searches only the folders you explicitly add. It never scans your entire hard drive, and it never sends your files, searches, or history to any cloud server.",
          "When you add a folder, Findora builds a local index on your computer containing file names, folder paths, file sizes, modified dates, extracted text (for text, source code, Markdown, PDF, and DOCX files), and code/document headings.",
        ],
      },
      {
        heading: "What Findora never does",
        body: [
          "Findora never modifies, moves, or deletes your files. Removing a folder from Findora only removes its entries from Findora's local search index.",
          "Findora never downloads AI models in the background and never connects to the internet during normal use.",
        ],
      },
    ],
  },
  {
    id: "folders",
    title: "2. Adding & Managing Folders",
    summary: "Select roots, track indexing, pause, resume, or remove.",
    sections: [
      {
        heading: "Adding folders",
        body: [
          "Open Folders in the sidebar (or press Ctrl+Shift+F), then click Add Folder… to pick any directory on your computer, or paste a folder path directly.",
          "You can add multiple folders (for example, ~/Projects and ~/Documents). Findora prevents adding duplicate or overlapping parent/child folders.",
        ],
      },
      {
        heading: "Pausing, reconciling, and removing",
        body: [
          "Pause stops background monitoring and indexing for a folder until you click Resume.",
          "Reconcile rescans a folder to synchronize any changes that happened while Findora was closed or paused.",
          "Remove asks for confirmation and deletes the folder from Findora's index only — your actual files on disk remain completely untouched.",
        ],
      },
    ],
  },
  {
    id: "searching",
    title: "3. Searching & Actions",
    summary: "Keyword, Semantic, Hybrid modes, filters, and keyboard shortcuts.",
    sections: [
      {
        heading: "Search modes explained",
        body: [
          "Keyword: Finds exact words, file names, extensions, code symbols, and phrases. Works immediately with zero AI model installed.",
          "Semantic: Finds conceptually related files even when the exact words differ (requires a verified local ONNX embedding model).",
          "Hybrid (recommended): Combines Keyword, Semantic, and code/document structure ranking for the best results.",
          "Note: Semantic search can only match text that Findora was able to extract from supported files.",
        ],
      },
      {
        heading: "Filters and result actions",
        body: [
          "Use the filter bar below the search box to narrow by Search Mode, Folder Root, Type (Files or Folders), Sort Order, or Extension (e.g. pdf, rs, py).",
          "Press ArrowUp/ArrowDown to select a result, Enter to open it, Ctrl+K (or the Actions menu) for all actions: Open, Reveal in Dolphin, Open Containing Folder, Open Terminal Here, Copy Full Path, or Copy Relative Path.",
        ],
      },
    ],
  },
  {
    id: "models",
    title: "4. Local Embedding Models",
    summary: "Import, validate, switch, and troubleshoot local ONNX models.",
    sections: [
      {
        heading: "Why a model is optional",
        body: [
          "Keyword and metadata search work out of the box without any model. Adding a local ONNX embedding model enables conceptual semantic search.",
        ],
      },
      {
        heading: "Model compatibility contract",
        body: [
          "Findora loads local Sentence-Transformer / BGE / E5 models exported to ONNX. A model directory must contain 5 files: model.onnx, tokenizer.json, config.json (with hidden_size between 64 and 4096), special_tokens_map.json, and tokenizer_config.json.",
          "When you validate or switch a model in Models (or Settings -> Local AI), Findora verifies files, checks optional SHA-256 checksums, runs a test sentence inference, and verifies output dimensions.",
        ],
      },
      {
        heading: "Switching models safely",
        body: [
          "Different models use different vector spaces and dimensions (for example 384d vs 768d). Switching models clears old vectors and rebuilds the vector table cleanly while keeping all your indexed file metadata and keyword search intact.",
        ],
      },
    ],
  },
  {
    id: "exclusions",
    title: "5. Exclusions & Privacy",
    summary: "Full user control over excluded files, folders, and globs.",
    sections: [
      {
        heading: "No silent secret exclusions",
        body: [
          "Findora does not silently hide .env files or project configuration files by default. You decide what is excluded.",
          "Because environment files (.env), SSH keys (id_rsa, id_ed25519), and credential files may contain passwords or API keys, we recommend reviewing and enabling the Recommended Exclusions preset in Settings -> Exclusions.",
        ],
      },
      {
        heading: "Rule types and applying changes",
        body: [
          "You can add rules by Exact Path, File Name, Directory Name, Extension, or Glob pattern (* and ?), with optional case sensitivity.",
          "Use Preview before adding a rule to see which files match, then click Apply & Update Index to remove newly excluded entries from Findora's search index without deleting any files on disk.",
        ],
      },
    ],
  },
  {
    id: "troubleshooting",
    title: "6. Settings & Troubleshooting",
    summary: "Shortcuts, Wayland portal registration, and diagnostics.",
    sections: [
      {
        heading: "Wayland global shortcut (Ctrl+Shift+Space)",
        body: [
          "On KDE Plasma 6 Wayland, Findora registers its global shortcut through the XDG Desktop Portal. If the shortcut stops responding after a session change, click Retry Portal Registration in Settings -> General.",
        ],
      },
      {
        heading: "Privacy-safe diagnostics",
        body: [
          "If something seems wrong, open Settings -> Privacy & Diagnostics and click Export Redacted Diagnostics. All home paths and usernames are automatically masked before export.",
        ],
      },
    ],
  },
];

export function UserGuide({ onClose }: { onClose: () => void }) {
  const [activeId, setActiveId] = useState("what");
  const [filter, setFilter] = useState("");

  const visibleChapters = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return CHAPTERS;
    return CHAPTERS.filter(
      (c) =>
        c.title.toLowerCase().includes(q) ||
        c.summary.toLowerCase().includes(q) ||
        c.sections.some(
          (s) =>
            s.heading.toLowerCase().includes(q) ||
            s.body.some((b) => b.toLowerCase().includes(q))
        )
    );
  }, [filter]);

  const current =
    visibleChapters.find((c) => c.id === activeId) ?? visibleChapters[0];

  return (
    <div className="two-col-layout">
      <div className="subnav-col">
        <input
          className="field-input"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter guide..."
          aria-label="Filter user guide"
          style={{ marginBottom: "8px" }}
        />
        {visibleChapters.map((ch) => (
          <button
            key={ch.id}
            type="button"
            className={`subnav-btn${current?.id === ch.id ? " active" : ""}`}
            onClick={() => setActiveId(ch.id)}
          >
            {ch.title}
          </button>
        ))}
        <div style={{ marginTop: "auto", paddingTop: "12px" }}>
          <button
            type="button"
            className="btn"
            style={{ width: "100%" }}
            onClick={onClose}
          >
            Back to Search
          </button>
        </div>
      </div>

      <div className="subview-content">
        {current ? (
          <>
            <div className="page-header">
              <div>
                <h1 className="page-title">{current.title}</h1>
                <p className="page-subtitle">{current.summary}</p>
              </div>
            </div>
            {current.sections.map((sec) => (
              <section key={sec.heading} className="panel" style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                <h2 style={{ margin: 0, fontSize: "15px" }}>{sec.heading}</h2>
                {sec.body.map((p, idx) => (
                  <p key={idx} style={{ margin: 0, fontSize: "13.5px", color: "var(--text-secondary)", lineHeight: 1.55 }}>
                    {p}
                  </p>
                ))}
              </section>
            ))}
          </>
        ) : (
          <div className="panel">No help chapters matched “{filter}”.</div>
        )}
      </div>
    </div>
  );
}
