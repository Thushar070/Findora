import { Fragment, useMemo } from "react";
import type {
  MatchCategory,
  ModelStatus,
  RootSummary,
  SearchFilters,
  SearchMode,
  SearchResult,
} from "../types";
import { FilterDropdown, type DropdownOption } from "./FilterDropdown";
import {
  CheckCircleIcon,
  CloseIcon,
  ExternalOpenIcon,
  FileTypeBadge,
  FolderIcon,
  MoreVerticalIcon,
  SearchIcon,
} from "./Icons";
import { OnboardingBanner } from "./OnboardingBanner";

export type SortOrder = "relevance" | "modified_desc" | "name_asc";

export interface ResultActionItem {
  id: string;
  label: string;
  hint: string;
  run: (item: SearchResult) => void;
}

interface SearchViewProps {
  inputRef: React.RefObject<HTMLInputElement | null>;
  resultRefs: React.MutableRefObject<(HTMLLIElement | null)[]>;
  query: string;
  setQuery: (q: string) => void;
  searchMode: SearchMode;
  setSearchMode: (m: SearchMode) => void;
  filters: SearchFilters;
  setFilters: React.Dispatch<React.SetStateAction<SearchFilters>>;
  extInput: string;
  setExtInput: (v: string) => void;
  sortOrder: SortOrder;
  setSortOrder: (s: SortOrder) => void;
  roots: RootSummary[];
  modelStatus: ModelStatus | null;
  searchResults: SearchResult[];
  searchMeta: { total: number; ms: number } | null;
  searching: boolean;
  searchError: string | null;
  actionFeedback: string | null;
  hasActiveSearch: boolean;
  selectedIndex: number;
  setSelectedIndex: (i: number) => void;
  actionMenuOpen: boolean;
  setActionMenuOpen: React.Dispatch<React.SetStateAction<boolean>>;
  actionMenuIndex: number;
  resultActions: ResultActionItem[];
  onOpenResult: (path: string) => void;
  onTriggerSearch: () => void;
  onClearSearch: () => void;
  onboardingVisible: boolean;
  onboardingStep: number;
  setOnboardingStep: (s: number) => void;
  onDismissOnboarding: () => void;
  onPickAndAddFolder: () => void;
  onNavigateFolders: () => void;
  onNavigateModels: () => void;
  onNavigateExclusions: () => void;
  exampleQueries: string[];
}

function formatRelativeDate(ts: number | null): string {
  if (!ts) return "Unknown date";
  const diffSec = Math.max(0, Math.floor(Date.now() / 1000) - ts);
  if (diffSec < 60) return "Modified just now";
  if (diffSec < 3600) return `Modified ${Math.floor(diffSec / 60)}m ago`;
  if (diffSec < 86400) return `Modified ${Math.floor(diffSec / 3600)}h ago`;
  const days = Math.floor(diffSec / 86400);
  if (days === 1) return "Modified yesterday";
  if (days < 30) return `Modified ${days} days ago`;
  return `Modified ${new Date(ts * 1000).toLocaleDateString()}`;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function categoryBadgeLabel(cat: MatchCategory, ext: string | null): string {
  if (cat === "document_heading" || ext === "md" || ext === "pdf" || ext === "docx") {
    return "Documentation";
  }
  if (cat === "symbol_exact" || cat === "symbol_signature" || cat === "import_match") {
    return "Source Code";
  }
  switch (cat) {
    case "exact_filename":
    case "filename_prefix":
    case "filename_substring":
      return "Filename";
    case "relative_path":
      return "Path";
    case "semantic":
      return "Semantic";
    case "hybrid":
      return "Hybrid";
    default:
      return "Content";
  }
}

function relevanceLabel(score: number): { text: string; cls: string } {
  if (score >= 0.72) return { text: "High relevance", cls: "relevance-high" };
  if (score >= 0.4) return { text: "Medium relevance", cls: "relevance-med" };
  return { text: "Matched", cls: "" };
}

function renderHighlightedSnippet(snippet: string) {
  const parts = snippet.split(/(\[[^\]]+\])/g);
  return parts.map((part, idx) => {
    if (part.startsWith("[") && part.endsWith("]") && part.length > 2) {
      return <mark key={idx}>{part.slice(1, -1)}</mark>;
    }
    return <Fragment key={idx}>{part}</Fragment>;
  });
}

export function SearchView(props: SearchViewProps) {
  const {
    inputRef,
    resultRefs,
    query,
    setQuery,
    searchMode,
    setSearchMode,
    filters,
    setFilters,
    extInput,
    setExtInput,
    sortOrder,
    setSortOrder,
    roots,
    modelStatus,
    searchResults,
    searchMeta,
    searching,
    searchError,
    actionFeedback,
    hasActiveSearch,
    selectedIndex,
    setSelectedIndex,
    actionMenuOpen,
    setActionMenuOpen,
    actionMenuIndex,
    resultActions,
    onOpenResult,
    onTriggerSearch,
    onClearSearch,
    onboardingVisible,
    onboardingStep,
    setOnboardingStep,
    onDismissOnboarding,
    onPickAndAddFolder,
    onNavigateFolders,
    onNavigateModels,
    onNavigateExclusions,
    exampleQueries,
  } = props;

  const sortedResults = useMemo(() => {
    if (sortOrder === "relevance") return searchResults;
    const copy = [...searchResults];
    if (sortOrder === "modified_desc") {
      copy.sort((a, b) => (b.modified_ts ?? 0) - (a.modified_ts ?? 0));
    } else if (sortOrder === "name_asc") {
      copy.sort((a, b) => a.name.localeCompare(b.name));
    }
    return copy;
  }, [searchResults, sortOrder]);

  const totalIndexedFiles = useMemo(
    () => roots.reduce((acc, r) => acc + r.file_count, 0),
    [roots]
  );
  const scanningRoots = useMemo(
    () => roots.filter((r) => r.status === "scanning"),
    [roots]
  );

  const modeOptions: DropdownOption<SearchMode>[] = [
    { value: "hybrid", label: "Hybrid" },
    { value: "keyword_only", label: "Keyword Only" },
    { value: "semantic_only", label: "Semantic Only" },
  ];

  const folderOptions: DropdownOption<string>[] = [
    { value: "all", label: "All Folders" },
    ...roots.map((r) => ({ value: String(r.id), label: r.display_name })),
  ];

  const typeOptions: DropdownOption<string>[] = [
    { value: "all", label: "All Types" },
    { value: "file", label: "Files" },
    { value: "directory", label: "Folders" },
  ];

  const sortOptions: DropdownOption<SortOrder>[] = [
    { value: "relevance", label: "Relevance" },
    { value: "modified_desc", label: "Newest First" },
    { value: "name_asc", label: "Name (A–Z)" },
  ];

  return (
    <div className="view-scroll">
      <div className="page-header">
        <div>
          <h1 className="page-title">Search your files</h1>
          <p className="page-subtitle">
            Find documents, code, notes and more using keywords or natural language.
          </p>
        </div>
      </div>

      <div className="search-box-row">
        <div className="search-input-wrap">
          <span className="search-input-icon">
            <SearchIcon size={16} />
          </span>
          <input
            ref={inputRef}
            type="text"
            className="search-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !hasActiveSearch) {
                onTriggerSearch();
              }
            }}
            placeholder="Describe what you remember about a file or project..."
            aria-label="Search query"
          />
          {hasActiveSearch && (
            <button
              type="button"
              className="search-clear-btn"
              aria-label="Clear"
              onClick={onClearSearch}
            >
              <CloseIcon size={14} />
            </button>
          )}
        </div>
        <button
          type="button"
          className="btn btn-primary"
          onClick={onTriggerSearch}
        >
          <SearchIcon size={15} />
          <span>Search</span>
        </button>
      </div>

      <div className="filters-row">
        <FilterDropdown
          label="Search mode"
          value={searchMode}
          options={modeOptions}
          onChange={setSearchMode}
        />
        <FilterDropdown
          label="Filter by folder"
          value={filters.root_id !== null ? String(filters.root_id) : "all"}
          options={folderOptions}
          onChange={(val) =>
            setFilters((f) => ({
              ...f,
              root_id: val === "all" ? null : Number(val),
            }))
          }
          icon={<FolderIcon size={13} />}
        />
        <FilterDropdown
          label="Filter by type"
          value={filters.entry_type ?? "all"}
          options={typeOptions}
          onChange={(val) =>
            setFilters((f) => ({
              ...f,
              entry_type: val === "all" ? null : (val as "file" | "directory"),
            }))
          }
        />
        <FilterDropdown
          label="Sort order"
          value={sortOrder}
          options={sortOptions}
          onChange={setSortOrder}
        />
        <input
          type="text"
          className="ext-filter-input"
          value={extInput}
          onChange={(e) => {
            const v = e.target.value;
            setExtInput(v);
            setFilters((f) => ({
              ...f,
              extension: v.trim() || null,
            }));
          }}
          placeholder="ext (pdf, rs…)"
          aria-label="Filter by extension"
        />
      </div>

      {!modelStatus?.loaded && (
        <div className="notice-bar">
          <span>
            <strong>Keyword search active:</strong> No local embedding model is loaded, so conceptual semantic matching is unavailable.
          </span>
          <button type="button" className="btn btn-sm" onClick={onNavigateModels}>
            Configure Local AI
          </button>
        </div>
      )}

      {scanningRoots.length > 0 && (
        <div className="notice-bar warning">
          <span>
            <strong>Indexing in progress:</strong> Scanning {scanningRoots.map((r) => r.display_name).join(", ")}… Search results remain live while indexing completes.
          </span>
          <button type="button" className="btn btn-sm" onClick={onNavigateFolders}>
            View Progress
          </button>
        </div>
      )}

      {onboardingVisible && (
        <OnboardingBanner
          step={onboardingStep}
          setStep={setOnboardingStep}
          rootsCount={roots.length}
          modelLoaded={Boolean(modelStatus?.loaded)}
          onAddFolder={onPickAndAddFolder}
          onOpenExclusions={onNavigateExclusions}
          onOpenModels={onNavigateModels}
          onOpenFolders={onNavigateFolders}
          onRunExampleQuery={() => {
            setQuery(exampleQueries[0]);
            inputRef.current?.focus();
          }}
          onDismiss={onDismissOnboarding}
        />
      )}

      {actionFeedback && (
        <div className="notice-bar success">
          <span>{actionFeedback}</span>
        </div>
      )}

      {searchError && (
        <div className="notice-bar error">
          <span>{searchError}</span>
        </div>
      )}

      {roots.length === 0 ? (
        <div className="panel" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <div>
            <strong>No folders indexed yet.</strong>
            <div style={{ fontSize: "13px", color: "var(--text-secondary)", marginTop: "2px" }}>
              Add a project or documents folder to let Findora search its files locally.
            </div>
          </div>
          <button type="button" className="btn btn-primary" onClick={onNavigateFolders}>
            Add Folder
          </button>
        </div>
      ) : (
        <div className="results-summary-bar">
          <span>
            {searching
              ? "Searching…"
              : hasActiveSearch && searchMeta
                ? `${searchMeta.total} result${searchMeta.total === 1 ? "" : "s"} · Searched ${roots.length} folder${roots.length === 1 ? "" : "s"} in ${searchMeta.ms < 10 ? searchMeta.ms.toFixed(1) : Math.round(searchMeta.ms)} ms`
                : `Ready to search across ${roots.length} indexed folder${roots.length === 1 ? "" : "s"}`}
          </span>
          <span className="indexed-pill">
            <CheckCircleIcon size={14} />
            <span>
              {scanningRoots.length > 0
                ? `Indexing (${totalIndexedFiles} files)`
                : `Indexed (${totalIndexedFiles} files)`}
            </span>
          </span>
        </div>
      )}

      {!hasActiveSearch && roots.length > 0 && (
        <div className="panel-subtle">
          <div style={{ fontSize: "12.5px", fontWeight: 600, color: "var(--text-secondary)" }}>
            Try describing what you remember:
          </div>
          <div className="example-chips">
            {exampleQueries.map((ex) => (
              <button
                key={ex}
                type="button"
                className="example-chip"
                onClick={() => {
                  setQuery(ex);
                  inputRef.current?.focus();
                }}
              >
                “{ex}”
              </button>
            ))}
          </div>
        </div>
      )}

      {hasActiveSearch && !searching && !searchError && sortedResults.length === 0 && (
        <div className="panel">
          <strong>No matching files found</strong>{" "}
          {query.trim() ? (
            <>
              for <code>{query}</code>.
            </>
          ) : (
            "for the current filters."
          )}
          <div style={{ fontSize: "13px", color: "var(--text-secondary)", marginTop: "4px" }}>
            Try different keywords, switch to Hybrid mode, broaden your filters, or check your indexed folders.
          </div>
        </div>
      )}

      {sortedResults.length > 0 && (
        <ul className="results-list" aria-label="Search results">
          {sortedResults.map((item, idx) => {
            const isSelected = idx === selectedIndex;
            const rel = relevanceLabel(item.score);
            const cat = categoryBadgeLabel(item.match_category, item.extension);
            const displayPath = `${item.root_name}/${item.relative_path}`;

            return (
              <li
                key={item.entry_id}
                ref={(el) => {
                  resultRefs.current[idx] = el;
                }}
                className={`result-card${isSelected ? " selected" : ""}`}
                onClick={() => {
                  setSelectedIndex(idx);
                  setActionMenuOpen(false);
                }}
                onDoubleClick={() => onOpenResult(item.absolute_path)}
              >
                <FileTypeBadge extension={item.extension} entryType={item.entry_type} />

                <div className="result-body">
                  <div className="result-top-row">
                    <span className="result-name">{item.name}</span>
                    <span className="result-time-size">
                      {formatRelativeDate(item.modified_ts)} • {formatBytes(item.size_bytes)}
                    </span>
                  </div>

                  <div className="result-path-row">
                    <FolderIcon size={12} />
                    <span>{displayPath}</span>
                  </div>

                  {item.snippet && (
                    <div className="result-snippet">
                      {renderHighlightedSnippet(item.snippet)}
                    </div>
                  )}

                  <div className="result-footer-row">
                    <span className="meta-tag">{cat}</span>
                    <span className={`meta-tag ${rel.cls}`}>{rel.text}</span>
                    <span className="result-reason">| {item.match_reason}</span>
                  </div>
                </div>

                <div className="result-actions-col">
                  <button
                    type="button"
                    className="icon-action-btn"
                    title="Open file"
                    aria-label={`Open ${item.name}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onOpenResult(item.absolute_path);
                    }}
                  >
                    <ExternalOpenIcon size={14} />
                  </button>
                  <button
                    type="button"
                    className="icon-action-btn"
                    title="More actions (Ctrl+K)"
                    aria-label={`Actions for ${item.name}`}
                    aria-haspopup="menu"
                    aria-expanded={isSelected && actionMenuOpen}
                    onClick={(e) => {
                      e.stopPropagation();
                      setSelectedIndex(idx);
                      setActionMenuOpen((prev) => (isSelected ? !prev : true));
                    }}
                  >
                    <MoreVerticalIcon size={14} />
                  </button>
                </div>

                {isSelected && actionMenuOpen && (
                  <div
                    className="action-popover"
                    role="menu"
                    aria-label="Result actions"
                    onClick={(e) => e.stopPropagation()}
                  >
                    {resultActions.map((act, aIdx) => (
                      <button
                        key={act.id}
                        type="button"
                        role="menuitem"
                        className={`action-popover-item${aIdx === actionMenuIndex ? " active" : ""}`}
                        onClick={() => act.run(item)}
                      >
                        <span>{act.label}</span>
                        <span className="action-hint">{act.hint}</span>
                      </button>
                    ))}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
