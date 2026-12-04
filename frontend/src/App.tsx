import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { UserGuide } from "./UserGuide";
import {
  BookIcon,
  FolderIcon,
  ModelsIcon,
  SearchIcon,
  SettingsIcon,
  ShieldIcon,
} from "./components/Icons";
import { FoldersView } from "./components/FoldersView";
import { ModelsView } from "./components/ModelsView";
import {
  SearchView,
  type ResultActionItem,
  type SortOrder,
} from "./components/SearchView";
import { SettingsView, type SettingsTab } from "./components/SettingsView";
import type {
  CacheStats,
  EmbeddingIndexStats,
  EmbeddingProgressEvent,
  ExclusionConfig,
  ExclusionRule,
  ExclusionRuleType,
  LauncherSettings,
  LauncherStatePayload,
  ModelProfile,
  ModelStatus,
  RootSummary,
  ScanProgressEvent,
  SearchFilters,
  SearchMode,
  SearchResponse,
  SearchResult,
  ShortcutStatus,
  SwitchModelResponse,
  SyncStatusPayload,
} from "./types";

const DEFAULT_MODEL_PROFILE: ModelProfile = {
  model_id: "BAAI/bge-small-en-v1.5",
  model_dir: null,
  expected_sha256:
    "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
  pooling: "auto",
  normalize: true,
  query_prefix: "Represent this sentence for searching relevant passages: ",
  max_length: 512,
};

const DEFAULT_SETTINGS: LauncherSettings = {
  shortcut_enabled: false,
  shortcut: "",
  start_hidden: false,
  hide_on_blur: false,
  hide_after_open: false,
  default_search_mode: "hybrid",
  search_result_limit: 25,
  theme: "light",
  onboarding_completed: false,
  exclusions: {
    excluded_dirs: [],
    excluded_files: [],
    excluded_extensions: [],
    excluded_prefixes: [],
    rules: [],
  },
  model_dir: null,
  expected_model_sha256: null,
  model_profile: DEFAULT_MODEL_PROFILE,
  embedding_batch_size: 16,
  chunk_config: {
    chunk_chars: 800,
    overlap_chars: 160,
    min_chunk_chars: 40,
  },
  monitoring_enabled: false,
  debounce_ms: 250,
};

const EMPTY_FILTERS: SearchFilters = {
  root_id: null,
  extension: null,
  entry_type: null,
  min_size_bytes: null,
  max_size_bytes: null,
  modified_after_ts: null,
};

const EXAMPLE_QUERIES = [
  "Find my project where I implemented authentication",
  "Where is my networks assignment PDF?",
  "Find the file containing my BFS implementation",
  "Find the document about machine learning experiments",
];

type ViewMode = "launcher" | "folders" | "models" | "settings" | "help";

export function App() {
  const inputRef = useRef<HTMLInputElement>(null);
  const resultRefs = useRef<(HTMLLIElement | null)[]>([]);

  const [view, setView] = useState<ViewMode>("launcher");
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [onboardingStep, setOnboardingStep] = useState(1);

  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<SearchFilters>(EMPTY_FILTERS);
  const [searchMode, setSearchMode] = useState<SearchMode>("hybrid");
  const [extInput, setExtInput] = useState("");
  const [sortOrder, setSortOrder] = useState<SortOrder>("relevance");
  const [selectedIndex, setSelectedIndex] = useState(0);

  const [settings, setSettings] = useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [draftSettings, setDraftSettings] =
    useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [roots, setRoots] = useState<RootSummary[]>([]);
  const [manualPath, setManualPath] = useState("");
  const [rootError, setRootError] = useState<string | null>(null);

  const [searchResults, setSearchResults] = useState<SearchResult[]>([]);
  const [searchMeta, setSearchMeta] = useState<{
    total: number;
    ms: number;
  } | null>(null);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);

  const [shortcutStatus, setShortcutStatus] = useState<ShortcutStatus>({
    kind: "disabled",
  });
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [embStats, setEmbStats] = useState<EmbeddingIndexStats>({
    total_chunks: 0,
    total_vectors: 0,
    embedded_files: 0,
    pending_files: 0,
  });
  const [embProgress, setEmbProgress] =
    useState<EmbeddingProgressEvent | null>(null);
  const [syncStatus, setSyncStatus] = useState<SyncStatusPayload>({
    monitoring_enabled: true,
    roots: [],
  });

  const [actionMenuOpen, setActionMenuOpen] = useState(false);
  const [actionMenuIndex, setActionMenuIndex] = useState(0);
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);

  const [newRuleType, setNewRuleType] =
    useState<ExclusionRuleType>("file_name");
  const [newRulePattern, setNewRulePattern] = useState("");
  const [newRuleCase, setNewRuleCase] = useState(true);
  const [rulePreview, setRulePreview] = useState<string[] | null>(null);
  const [recPreview, setRecPreview] = useState<ExclusionConfig | null>(null);

  const [modelDraft, setModelDraft] = useState<ModelProfile>(
    DEFAULT_MODEL_PROFILE
  );
  const [modelTestStatus, setModelTestStatus] = useState<ModelStatus | null>(
    null
  );

  const hasActiveFilters =
    filters.root_id !== null ||
    filters.entry_type !== null ||
    (filters.extension !== null && filters.extension.trim().length > 0);
  const hasActiveSearch = query.trim().length > 0 || hasActiveFilters;

  const focusSearch = useCallback(() => {
    requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
  }, []);

  const hideLauncher = useCallback(() => {
    void invoke("hide_launcher").catch(() => {});
  }, []);

  const refreshRoots = useCallback(() => {
    void invoke<RootSummary[]>("list_roots")
      .then((list) => setRoots(list))
      .catch(() => {});
  }, []);

  const refreshEmbStats = useCallback(() => {
    void invoke<EmbeddingIndexStats>("get_embedding_stats")
      .then((s) => setEmbStats(s))
      .catch(() => {});
  }, []);

  const refreshSyncStatus = useCallback(() => {
    void invoke<SyncStatusPayload>("get_sync_status")
      .then((s) => setSyncStatus(s))
      .catch(() => {});
  }, []);

  const refreshCacheStats = useCallback(() => {
    void invoke<CacheStats>("get_cache_stats")
      .then((s) => setCacheStats(s))
      .catch(() => {});
  }, []);

  const persistSettings = useCallback((next: LauncherSettings) => {
    return invoke<LauncherSettings>("update_settings", {
      newSettings: next,
    }).then((saved) => {
      setSettings(saved);
      setDraftSettings(saved);
      return saved;
    });
  }, []);

  const executeSearchNow = useCallback(
    (q: string, f: SearchFilters, mode: SearchMode, limit: number) => {
      setSearching(true);
      setSearchError(null);
      void invoke<SearchResponse>("search", {
        query: q,
        filters: f,
        mode,
        limit: limit || 25,
      })
        .then((resp) => {
          setSearchResults(resp.results);
          setSearchMeta({
            total: resp.total_hits,
            ms: resp.query_time_ms,
          });
          setSelectedIndex(0);
          setActionMenuOpen(false);
        })
        .catch((err: unknown) => {
          setSearchError(String(err));
          setSearchResults([]);
        })
        .finally(() => {
          setSearching(false);
        });
    },
    []
  );

  const retryShortcut = useCallback(() => {
    setFeedback(null);
    void invoke("retry_shortcut_registration").catch((err: unknown) => {
      setFeedback(`Retry failed: ${String(err)}`);
    });
  }, []);

  const addRootByPath = useCallback((path: string) => {
    const trimmed = path.trim();
    if (!trimmed) return;
    setRootError(null);
    void invoke<RootSummary>("add_root", { path: trimmed })
      .then((added) => {
        setManualPath("");
        setRoots((prev) => [...prev, added]);
      })
      .catch((err: unknown) => {
        setRootError(String(err));
      });
  }, []);

  const pickAndAddFolder = useCallback(() => {
    setRootError(null);
    void invoke<string | null>("pick_folder")
      .then((selected) => {
        if (selected) addRootByPath(selected);
      })
      .catch((err: unknown) => {
        setRootError(String(err));
      });
  }, [addRootByPath]);

  const handleOpenResult = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_result_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) hideLauncher();
        })
        .catch((err: unknown) => setActionFeedback(String(err)));
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleRevealResult = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("reveal_result_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) hideLauncher();
        })
        .catch((err: unknown) => setActionFeedback(String(err)));
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleOpenFolder = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_result_folder", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) hideLauncher();
        })
        .catch((err: unknown) => setActionFeedback(String(err)));
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleOpenTerminal = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_terminal_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) hideLauncher();
        })
        .catch((err: unknown) => setActionFeedback(String(err)));
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleCopyPath = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke<string>("copy_result_path", { path })
      .then(async (validated) => {
        if (navigator.clipboard) {
          await navigator.clipboard.writeText(validated);
        }
        setActionMenuOpen(false);
        setActionFeedback(`Copied path: ${validated}`);
      })
      .catch((err: unknown) => setActionFeedback(String(err)));
  }, []);

  const handleCopyRelativePath = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke<string>("get_relative_result_path", { path })
      .then(async (rel) => {
        if (navigator.clipboard) {
          await navigator.clipboard.writeText(rel);
        }
        setActionMenuOpen(false);
        setActionFeedback(`Copied relative path: ${rel}`);
      })
      .catch((err: unknown) => setActionFeedback(String(err)));
  }, []);

  const resultActions: ResultActionItem[] = useMemo(
    () => [
      {
        id: "open",
        label: "Open File / Folder",
        hint: "Enter",
        run: (item) => handleOpenResult(item.absolute_path),
      },
      {
        id: "reveal",
        label: "Reveal in Dolphin",
        hint: "Ctrl+Enter",
        run: (item) => handleRevealResult(item.absolute_path),
      },
      {
        id: "folder",
        label: "Open Containing Folder",
        hint: "Folder",
        run: (item) => handleOpenFolder(item.absolute_path),
      },
      {
        id: "terminal",
        label: "Open Terminal Here",
        hint: "Ctrl+T",
        run: (item) => handleOpenTerminal(item.absolute_path),
      },
      {
        id: "copy-abs",
        label: "Copy Full Path",
        hint: "Ctrl+Shift+C",
        run: (item) => handleCopyPath(item.absolute_path),
      },
      {
        id: "copy-rel",
        label: "Copy Relative Path",
        hint: "Ctrl+Alt+C",
        run: (item) => handleCopyRelativePath(item.absolute_path),
      },
    ],
    [
      handleCopyPath,
      handleCopyRelativePath,
      handleOpenFolder,
      handleOpenResult,
      handleOpenTerminal,
      handleRevealResult,
    ]
  );

  useEffect(() => {
    focusSearch();

    void invoke<LauncherStatePayload>("get_launcher_state")
      .then((payload) => {
        setSettings(payload.settings);
        setDraftSettings(payload.settings);
        setModelDraft(payload.settings.model_profile ?? DEFAULT_MODEL_PROFILE);
        setSearchMode(payload.settings.default_search_mode);
        setShortcutStatus(payload.shortcut_status);
        setRoots(payload.roots);
        setModelStatus(payload.model_status);
        setEmbStats(payload.embedding_stats);
        setSyncStatus(payload.sync_status);
      })
      .catch(() => {});

    const onWindowFocus = () => focusSearch();
    window.addEventListener("focus", onWindowFocus);

    let unlistenActivated: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;
    let unlistenProgress: (() => void) | undefined;
    let unlistenModel: (() => void) | undefined;
    let unlistenEmb: (() => void) | undefined;

    void listen<string>("shortcut-activated", () => {
      setView("launcher");
      focusSearch();
    }).then((fn) => {
      unlistenActivated = fn;
    }).catch(() => {});

    void listen<ShortcutStatus>("shortcut-status", (event) => {
      setShortcutStatus(event.payload);
    }).then((fn) => {
      unlistenStatus = fn;
    }).catch(() => {});

    void listen<ModelStatus>("model-status", (event) => {
      setModelStatus(event.payload);
    }).then((fn) => {
      unlistenModel = fn;
    }).catch(() => {});

    void listen<EmbeddingProgressEvent>("embedding-progress", (event) => {
      setEmbProgress(event.payload);
      if (
        event.payload.status === "completed" ||
        event.payload.status === "paused" ||
        event.payload.status === "cancelled" ||
        event.payload.status === "failed"
      ) {
        refreshEmbStats();
      }
    }).then((fn) => {
      unlistenEmb = fn;
    }).catch(() => {});

    void listen<ScanProgressEvent>("scan-progress", (event) => {
      const p = event.payload;
      setRoots((prev) =>
        prev.map((r) =>
          r.id === p.root_id
            ? {
                ...r,
                status: p.status,
                file_count: p.files_discovered,
                dir_count: p.dirs_discovered,
                last_error: p.message,
              }
            : r
        )
      );
      if (
        p.status === "completed" ||
        p.status === "failed" ||
        p.status === "paused"
      ) {
        refreshRoots();
        refreshEmbStats();
      }
    }).then((fn) => {
      unlistenProgress = fn;
    }).catch(() => {});

    return () => {
      window.removeEventListener("focus", onWindowFocus);
      unlistenActivated?.();
      unlistenStatus?.();
      unlistenProgress?.();
      unlistenModel?.();
      unlistenEmb?.();
    };
  }, [focusSearch, refreshEmbStats, refreshRoots]);

  useEffect(() => {
    resultRefs.current[selectedIndex]?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex, searchResults.length]);

  useEffect(() => {
    if (view !== "launcher" || !hasActiveSearch) {
      setSearchResults([]);
      setSearchMeta(null);
      setSearching(false);
      setSearchError(null);
      setActionMenuOpen(false);
      return;
    }

    const timer = window.setTimeout(() => {
      executeSearchNow(
        query,
        filters,
        searchMode,
        settings.search_result_limit || 25
      );
    }, 120);

    return () => window.clearTimeout(timer);
  }, [
    executeSearchNow,
    filters,
    hasActiveSearch,
    query,
    searchMode,
    settings.search_result_limit,
    view,
  ]);

  useEffect(() => {
    if (view !== "folders" && !(view === "settings" && settingsTab === "folders")) {
      return;
    }
    refreshSyncStatus();
    const id = window.setInterval(refreshSyncStatus, 2500);
    return () => window.clearInterval(id);
  }, [refreshSyncStatus, settingsTab, view]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        setActionMenuOpen(false);
        setView((prev) => {
          if (prev !== "settings") {
            setDraftSettings(settings);
            refreshEmbStats();
            return "settings";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        setActionMenuOpen(false);
        setView((prev) => {
          if (prev !== "folders") {
            refreshSyncStatus();
            return "folders";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.key === "F1") {
        event.preventDefault();
        setView((prev) => (prev === "help" ? "launcher" : "help"));
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (actionMenuOpen) {
          setActionMenuOpen(false);
          focusSearch();
        } else if (view !== "launcher") {
          setView("launcher");
          focusSearch();
        } else if (hasActiveSearch) {
          setQuery("");
          setFilters(EMPTY_FILTERS);
          setExtInput("");
          setSelectedIndex(0);
        } else {
          hideLauncher();
        }
        return;
      }

      if (view !== "launcher") return;
      const activeHit = hasActiveSearch ? searchResults[selectedIndex] : null;

      if (
        activeHit &&
        ((event.ctrlKey && event.key.toLowerCase() === "k") ||
          (event.shiftKey && event.key === "Enter") ||
          event.key === "F10")
      ) {
        event.preventDefault();
        setActionMenuIndex(0);
        setActionMenuOpen((prev) => !prev);
        return;
      }

      if (actionMenuOpen && activeHit) {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          setActionMenuIndex((prev) => (prev + 1) % resultActions.length);
          return;
        }
        if (event.key === "ArrowUp") {
          event.preventDefault();
          setActionMenuIndex(
            (prev) => (prev - 1 + resultActions.length) % resultActions.length
          );
          return;
        }
        if (event.key === "Enter") {
          event.preventDefault();
          resultActions[actionMenuIndex]?.run(activeHit);
          return;
        }
      }

      if (activeHit && event.ctrlKey && !event.shiftKey && event.key === "Enter") {
        event.preventDefault();
        handleRevealResult(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && !event.shiftKey && event.key.toLowerCase() === "t") {
        event.preventDefault();
        handleOpenTerminal(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "c") {
        event.preventDefault();
        handleCopyPath(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && event.altKey && event.key.toLowerCase() === "c") {
        event.preventDefault();
        handleCopyRelativePath(activeHit.absolute_path);
        return;
      }

      if (!hasActiveSearch || searchResults.length === 0) return;

      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedIndex((prev) => Math.min(prev + 1, searchResults.length - 1));
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedIndex((prev) => Math.max(prev - 1, 0));
      } else if (event.key === "Enter" && activeHit && !actionMenuOpen) {
        const tag = (event.target as HTMLElement | null)?.tagName;
        if (tag === "BUTTON" || tag === "SELECT") return;
        event.preventDefault();
        handleOpenResult(activeHit.absolute_path);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    actionMenuIndex,
    actionMenuOpen,
    focusSearch,
    handleCopyPath,
    handleCopyRelativePath,
    handleOpenResult,
    handleOpenTerminal,
    handleRevealResult,
    hasActiveSearch,
    hideLauncher,
    refreshEmbStats,
    refreshSyncStatus,
    resultActions,
    searchResults,
    selectedIndex,
    settings,
    view,
  ]);

  const activeRules = settings.exclusions.rules ?? [];

  const updateExclusionRules = (rules: ExclusionRule[], message?: string) => {
    const next: LauncherSettings = {
      ...settings,
      exclusions: { ...settings.exclusions, rules },
    };
    void persistSettings(next)
      .then(() => {
        if (message) setFeedback(message);
      })
      .catch((e) => setFeedback(String(e)));
  };

  const foldersProps = {
    roots,
    syncStatus,
    manualPath,
    setManualPath,
    rootError,
    onPickFolder: pickAndAddFolder,
    onAddPath: addRootByPath,
    onToggleMonitoring: (enabled: boolean) => {
      void invoke<SyncStatusPayload>("set_monitoring_enabled", { enabled })
        .then((s) => {
          setSyncStatus(s);
          setSettings((prev) => ({ ...prev, monitoring_enabled: enabled }));
          setDraftSettings((prev) => ({ ...prev, monitoring_enabled: enabled }));
        })
        .catch((e) => setRootError(String(e)));
    },
    onScanRoot: (rootId: number) => {
      setRootError(null);
      void invoke("start_root_scan", { rootId }).catch((e) => setRootError(String(e)));
    },
    onReconcileRoot: (rootId: number) => {
      setRootError(null);
      void invoke("trigger_root_reconcile", { rootId })
        .then(() => refreshSyncStatus())
        .catch((e) => setRootError(String(e)));
    },
    onPauseRoot: (rootId: number) => {
      void invoke<RootSummary>("pause_root", { rootId })
        .then((updated) => setRoots((prev) => prev.map((r) => (r.id === updated.id ? updated : r))))
        .catch((e) => setRootError(String(e)));
    },
    onResumeRoot: (rootId: number) => {
      void invoke<RootSummary>("resume_root", { rootId })
        .then((updated) => setRoots((prev) => prev.map((r) => (r.id === updated.id ? updated : r))))
        .catch((e) => setRootError(String(e)));
    },
    onRemoveRoot: (rootId: number) => {
      void invoke("remove_root", { rootId })
        .then(() => setRoots((prev) => prev.filter((r) => r.id !== rootId)))
        .catch((e) => setRootError(String(e)));
    },
  };

  const modelsProps = {
    modelStatus,
    embStats,
    embProgress,
    modelDraft,
    setModelDraft,
    modelTestStatus,
    feedback,
    onStartEmbedding: () => {
      setFeedback(null);
      void invoke("start_embedding_index", { rootId: null })
        .then(() => setFeedback("Started local embedding indexing."))
        .catch((e) => setFeedback(String(e)));
    },
    onPauseEmbedding: () => {
      void invoke("pause_embedding_index").catch(() => {});
    },
    onResumeEmbedding: () => {
      void invoke("resume_embedding_index").catch((e) => setFeedback(String(e)));
    },
    onUnloadModel: () => {
      void invoke<ModelStatus>("unload_model")
        .then((st) => {
          setModelStatus(st);
          setFeedback("Model unloaded from memory.");
        })
        .catch((e) => setFeedback(String(e)));
    },
    onRemoveRegistration: () => {
      void invoke<ModelStatus>("remove_model_registration")
        .then((st) => {
          setModelStatus(st);
          setModelDraft(DEFAULT_MODEL_PROFILE);
          setFeedback("Model registration removed. Keyword search remains active.");
        })
        .catch((e) => setFeedback(String(e)));
    },
    onTestModel: () => {
      setModelTestStatus(null);
      setFeedback(null);
      void invoke<ModelStatus>("test_model_profile", { profile: modelDraft })
        .then((st) => setModelTestStatus(st))
        .catch((e) => setFeedback(String(e)));
    },
    onSwitchModel: () => {
      setFeedback(null);
      void invoke<SwitchModelResponse>("switch_model_profile", { profile: modelDraft })
        .then((res) => {
          setModelStatus(res.status);
          refreshEmbStats();
          setFeedback(
            res.needs_reembed
              ? `Loaded ${res.status.model_id} (${res.status.dimensions}d). Previous vectors were cleared — click Generate Embeddings to embed with the new model.`
              : `Loaded ${res.status.model_id} (${res.status.dimensions}d).`
          );
        })
        .catch((e) => setFeedback(String(e)));
    },
  };

  const exclusionsProps = {
    rules: activeRules,
    newRuleType,
    setNewRuleType,
    newRulePattern,
    setNewRulePattern,
    newRuleCase,
    setNewRuleCase,
    rulePreview,
    recPreview,
    setRecPreview,
    onReviewRecommended: () => {
      void invoke<ExclusionConfig>("get_recommended_exclusions")
        .then((rec) => setRecPreview(rec))
        .catch((e) => setFeedback(String(e)));
    },
    onConfirmRecommended: () => {
      if (!recPreview) return;
      const merged = [...activeRules];
      for (const r of recPreview.rules) {
        if (!merged.some((e) => e.rule_type === r.rule_type && e.pattern === r.pattern)) {
          merged.push(r);
        }
      }
      updateExclusionRules(
        merged,
        "Recommended exclusions saved. Click Apply & Update Index to update existing entries."
      );
      setRecPreview(null);
    },
    onPreviewRule: () => {
      if (!newRulePattern.trim()) return;
      const rule: ExclusionRule = {
        id: `preview-${Date.now()}`,
        enabled: true,
        rule_type: newRuleType,
        pattern: newRulePattern.trim(),
        case_sensitive: newRuleCase,
        description: null,
      };
      void invoke<string[]>("preview_exclusion_rule", { rule })
        .then((hits) => setRulePreview(hits))
        .catch((e) => setFeedback(String(e)));
    },
    onAddRule: () => {
      const pat = newRulePattern.trim();
      if (!pat) return;
      const rule: ExclusionRule = {
        id: `custom-${Date.now()}`,
        enabled: true,
        rule_type: newRuleType,
        pattern: pat,
        case_sensitive: newRuleCase,
        description: null,
      };
      updateExclusionRules([...activeRules, rule], `Added exclusion rule "${pat}".`);
      setNewRulePattern("");
      setRulePreview(null);
    },
    onToggleRule: (id: string) => {
      updateExclusionRules(
        activeRules.map((x) => (x.id === id ? { ...x, enabled: !x.enabled } : x))
      );
    },
    onRemoveRule: (id: string) => {
      updateExclusionRules(activeRules.filter((x) => x.id !== id));
    },
    onApplyAndUpdateIndex: () => {
      void invoke<number>("apply_exclusions_and_reconcile")
        .then((n) => {
          refreshRoots();
          refreshEmbStats();
          setFeedback(`Reconciled ${n} folder(s) with updated exclusion rules.`);
        })
        .catch((e) => setFeedback(String(e)));
    },
  };

  const totalFiles = roots.reduce((acc, r) => acc + r.file_count, 0);
  const activeWatches = syncStatus.roots.filter((r) => r.watch_active).length;

  return (
    <div className="app-frame">
      <div className="app-body">
        <aside className="sidebar" aria-label="Primary navigation">
          <div className="sidebar-brand">
            <div className="brand-icon" aria-hidden="true">
              <SearchIcon size={18} />
            </div>
            <div className="brand-text">
              <span className="brand-title">Findora</span>
              <span className="brand-tagline">Your filesystem, understood.</span>
            </div>
          </div>

          <nav className="sidebar-nav">
            <button
              type="button"
              className={`nav-item${view === "launcher" ? " active" : ""}`}
              onClick={() => {
                setView("launcher");
                focusSearch();
              }}
            >
              <SearchIcon size={16} />
              <span>Search</span>
            </button>
            <button
              type="button"
              className={`nav-item${view === "folders" ? " active" : ""}`}
              onClick={() => {
                setView("folders");
                refreshSyncStatus();
              }}
            >
              <FolderIcon size={16} />
              <span>Folders</span>
              <span className="nav-badge">{roots.length}</span>
            </button>
            <button
              type="button"
              className={`nav-item${view === "models" ? " active" : ""}`}
              onClick={() => {
                setView("models");
                refreshEmbStats();
              }}
            >
              <ModelsIcon size={16} />
              <span>Models</span>
            </button>
            <button
              type="button"
              className={`nav-item${view === "settings" ? " active" : ""}`}
              onClick={() => {
                setDraftSettings(settings);
                refreshEmbStats();
                setView("settings");
              }}
            >
              <SettingsIcon size={16} />
              <span>Settings</span>
            </button>
            <button
              type="button"
              className={`nav-item${view === "help" ? " active" : ""}`}
              onClick={() => setView("help")}
            >
              <BookIcon size={16} />
              <span>Help & Guide</span>
            </button>
          </nav>

          <div className="privacy-card">
            <span className="privacy-card-icon">
              <ShieldIcon size={17} />
            </span>
            <div>
              <div className="privacy-card-title">Local & Offline</div>
              <div className="privacy-card-sub">
                All processing happens on this device.
              </div>
            </div>
          </div>
        </aside>

        <main className="main-content">
          {view === "launcher" && (
            <SearchView
              inputRef={inputRef}
              resultRefs={resultRefs}
              query={query}
              setQuery={setQuery}
              searchMode={searchMode}
              setSearchMode={setSearchMode}
              filters={filters}
              setFilters={setFilters}
              extInput={extInput}
              setExtInput={setExtInput}
              sortOrder={sortOrder}
              setSortOrder={setSortOrder}
              roots={roots}
              modelStatus={modelStatus}
              searchResults={searchResults}
              searchMeta={searchMeta}
              searching={searching}
              searchError={searchError}
              actionFeedback={actionFeedback}
              hasActiveSearch={hasActiveSearch}
              selectedIndex={selectedIndex}
              setSelectedIndex={setSelectedIndex}
              actionMenuOpen={actionMenuOpen}
              setActionMenuOpen={setActionMenuOpen}
              actionMenuIndex={actionMenuIndex}
              resultActions={resultActions}
              onOpenResult={handleOpenResult}
              onTriggerSearch={() => {
                if (hasActiveSearch) {
                  executeSearchNow(
                    query,
                    filters,
                    searchMode,
                    settings.search_result_limit || 25
                  );
                } else {
                  focusSearch();
                }
              }}
              onClearSearch={() => {
                setQuery("");
                setFilters(EMPTY_FILTERS);
                setExtInput("");
                setSelectedIndex(0);
                focusSearch();
              }}
              onboardingVisible={!settings.onboarding_completed}
              onboardingStep={onboardingStep}
              setOnboardingStep={setOnboardingStep}
              onDismissOnboarding={() => {
                void persistSettings({ ...settings, onboarding_completed: true });
              }}
              onPickAndAddFolder={pickAndAddFolder}
              onNavigateFolders={() => {
                setView("folders");
                refreshSyncStatus();
              }}
              onNavigateModels={() => {
                setView("models");
                refreshEmbStats();
              }}
              onNavigateExclusions={() => {
                setSettingsTab("exclusions");
                setView("settings");
              }}
              exampleQueries={EXAMPLE_QUERIES}
            />
          )}

          {view === "folders" && <FoldersView {...foldersProps} />}

          {view === "models" && <ModelsView {...modelsProps} />}

          {view === "settings" && (
            <SettingsView
              settingsTab={settingsTab}
              setSettingsTab={setSettingsTab}
              draftSettings={draftSettings}
              setDraftSettings={setDraftSettings}
              shortcutStatus={shortcutStatus}
              cacheStats={cacheStats}
              onRefreshCacheStats={refreshCacheStats}
              feedback={feedback}
              diagnosticsJson={diagnosticsJson}
              onSaveGeneralSettings={() => {
                setFeedback(null);
                void persistSettings(draftSettings)
                  .then((saved) => {
                    setSearchMode(saved.default_search_mode);
                    setFeedback("Settings saved.");
                  })
                  .catch((e) => setFeedback(String(e)));
              }}
              onRetryShortcut={retryShortcut}
              onRestartOnboarding={() => {
                void persistSettings({ ...settings, onboarding_completed: false })
                  .then(() => {
                    setOnboardingStep(1);
                    setView("launcher");
                    focusSearch();
                  })
                  .catch(() => {});
              }}
              onExportDiagnostics={() => {
                void invoke<string>("export_diagnostics")
                  .then((json) => {
                    setDiagnosticsJson(json);
                    if (navigator.clipboard) void navigator.clipboard.writeText(json);
                    setFeedback("Redacted diagnostics generated (and copied to clipboard).");
                  })
                  .catch((e) => setFeedback(String(e)));
              }}
              onClearEmbeddings={() => {
                void invoke<EmbeddingIndexStats>("clear_embedding_index")
                  .then((st) => {
                    setEmbStats(st);
                    setFeedback("Cleared vector embeddings.");
                  })
                  .catch((e) => setFeedback(String(e)));
              }}
              foldersProps={foldersProps}
              modelsProps={modelsProps}
              exclusionsProps={exclusionsProps}
            />
          )}

          {view === "help" && (
            <UserGuide
              onClose={() => {
                setView("launcher");
                focusSearch();
              }}
            />
          )}
        </main>
      </div>

      <footer className="status-bar">
        <div className="status-bar-left">
          <span className="status-item">
            <span
              className={`status-dot${
                roots.some((r) => r.status === "scanning") ? " warn" : ""
              }`}
            />
            <span>
              {roots.some((r) => r.status === "scanning") ? "Indexing…" : "Ready"}
            </span>
          </span>
          <span className="status-item">
            Model:{" "}
            {modelStatus?.loaded
              ? `${modelStatus.model_id} (${modelStatus.dimensions}d)`
              : "None (Keyword-only)"}
          </span>
          <span className="status-item">
            {roots.length} folder{roots.length === 1 ? "" : "s"} indexed ({totalFiles} files)
          </span>
          <span className="status-item">
            Sync: {syncStatus.monitoring_enabled ? `On (${activeWatches})` : "Paused"}
          </span>
        </div>
        <div className="status-item">
          {settings.shortcut_enabled && settings.shortcut ? (
            <>
              <kbd>{settings.shortcut}</kbd> to open Findora
            </>
          ) : (
            <span>Shortcut: Disabled</span>
          )}
        </div>
      </footer>
    </div>
  );
}
