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
          "Open Folders in the top bar (or press Ctrl+Shift+F), then click Add Folder... to pick any directory on your computer, or paste a folder path directly.",
          "You can add multiple folders (for example, ~/Projects and ~/Documents). Findora prevents adding duplicate or overlapping parent/child folders.",
        ],
      },
      {
        heading: "Pausing, reconciling, and removing",
        body: [
          "Pause stops background monitoring and indexing for a folder until you click Resume.",
          "Reconcile rescans a folder to synchronize any changes that happened while Findora was closed or paused.",
          "Remove deletes the folder from Findora's index only — your actual files on disk remain completely untouched.",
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
          "Use the filter bar below the search box to narrow by Search Mode, Folder Root, Type (Files or Folders), or Extension (e.g. pdf, rs, py).",
          "Press ArrowUp/ArrowDown to select a result, Enter to open it, Ctrl+K (or Actions) for all actions: Open, Reveal in File Manager (Dolphin), Open Containing Folder, Open Terminal Here, Copy Absolute Path, or Copy Relative Path.",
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
          "When you validate or switch a model in Settings -> Local AI, Findora verifies files, checks optional SHA-256 checksums, runs a test sentence inference, and verifies output dimensions.",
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
    summary: "Solutions for common issues on KDE Plasma 6 Wayland.",
    sections: [
      {
        heading: "Common fixes",
        body: [
          "Model not loading: Open Settings -> Local AI, verify the folder contains all 5 required ONNX/tokenizer files, or clear the Expected SHA-256 field if using a custom ONNX export.",
          "Semantic search says unavailable: Either load a local model in Settings -> Local AI or switch the search mode dropdown to Keyword.",
          "Global shortcut (Ctrl+Shift+Space) not responding: Open Settings -> General -> Retry Portal Registration, or bind `findora-desktop --activate` in KDE System Settings -> Shortcuts.",
          "Empty search results: Check Settings -> Indexed Folders to ensure your folder is added and completed scanning, and check Settings -> Exclusions to ensure your rule isn't hiding the file.",
          "Permission errors: Findora skips unreadable files/directories safely without crashing; check folder read permissions in your file manager.",
        ],
      },
    ],
  },
];

export function UserGuide({ onClose }: { onClose: () => void }) {
  const [activeId, setActiveId] = useState(CHAPTERS[0].id);
  const [guideFilter, setGuideFilter] = useState("");

  const filteredChapters = useMemo(() => {
    const q = guideFilter.trim().toLowerCase();
    if (!q) {
      return CHAPTERS;
    }
    return CHAPTERS.filter(
      (c) =>
        c.title.toLowerCase().includes(q) ||
        c.summary.toLowerCase().includes(q) ||
        c.sections.some(
          (s) =>
            s.heading.toLowerCase().includes(q) ||
            s.body.some((p) => p.toLowerCase().includes(q))
        )
    );
  }, [guideFilter]);

  const activeChapter =
    filteredChapters.find((c) => c.id === activeId) ??
    filteredChapters[0] ??
    CHAPTERS[0];

  return (
    <div className="split-layout">
      <nav className="side-nav" aria-label="User Guide Chapters">
        <input
          type="text"
          className="filter-input"
          style={{ width: "100%", marginBottom: "0.4rem" }}
          placeholder="Filter guide..."
          aria-label="Filter user guide"
          value={guideFilter}
          onChange={(e) => setGuideFilter(e.target.value)}
        />
        {filteredChapters.map((chap) => (
          <button
            key={chap.id}
            type="button"
            className="side-tab"
            aria-selected={activeChapter.id === chap.id}
            onClick={() => setActiveId(chap.id)}
          >
            {chap.title}
          </button>
        ))}
        <button
          type="button"
          className="btn"
          style={{ marginTop: "auto" }}
          onClick={onClose}
        >
          Back to Search
        </button>
      </nav>

      <div className="panel-content">
        <div className="notice notice-strong">
          <strong>{activeChapter.title}</strong> — {activeChapter.summary}
        </div>
        {activeChapter.sections.map((sec) => (
          <section key={sec.heading} className="notice">
            <h3>{sec.heading}</h3>
            {sec.body.map((para, idx) => (
              <p key={idx}>{para}</p>
            ))}
          </section>
        ))}
      </div>
    </div>
  );
}
