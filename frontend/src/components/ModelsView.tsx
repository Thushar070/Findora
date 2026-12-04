import type {
  EmbeddingIndexStats,
  EmbeddingProgressEvent,
  ModelPooling,
  ModelProfile,
  ModelStatus,
} from "../types";

interface ModelsViewProps {
  modelStatus: ModelStatus | null;
  embStats: EmbeddingIndexStats;
  embProgress: EmbeddingProgressEvent | null;
  modelDraft: ModelProfile;
  setModelDraft: React.Dispatch<React.SetStateAction<ModelProfile>>;
  modelTestStatus: ModelStatus | null;
  feedback: string | null;
  onStartEmbedding: () => void;
  onPauseEmbedding: () => void;
  onResumeEmbedding: () => void;
  onUnloadModel: () => void;
  onRemoveRegistration: () => void;
  onTestModel: () => void;
  onSwitchModel: () => void;
  embedded?: boolean;
}

export function ModelsView({
  modelStatus,
  embStats,
  embProgress,
  modelDraft,
  setModelDraft,
  modelTestStatus,
  feedback,
  onStartEmbedding,
  onPauseEmbedding,
  onResumeEmbedding,
  onUnloadModel,
  onRemoveRegistration,
  onTestModel,
  onSwitchModel,
  embedded = false,
}: ModelsViewProps) {
  return (
    <div
      className={embedded ? "" : "view-scroll"}
      style={embedded ? { display: "flex", flexDirection: "column", gap: "14px" } : undefined}
    >
      {!embedded && (
        <div className="page-header">
          <div>
            <h1 className="page-title">Local AI Models</h1>
            <p className="page-subtitle">
              Manage offline ONNX embedding models for semantic search. All inference runs locally on your CPU.
            </p>
          </div>
        </div>
      )}

      {feedback && (
        <div className="notice-bar">
          <span>{feedback}</span>
        </div>
      )}

      <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <div>
            <strong style={{ fontSize: "14px" }}>
              {modelStatus?.model_id ?? "BAAI/bge-small-en-v1.5"}
            </strong>
            <span
              className={`status-badge ${modelStatus?.loaded ? "completed" : ""}`}
              style={{ marginLeft: "8px" }}
            >
              {modelStatus?.loaded
                ? `Loaded (${modelStatus.dimensions}d, verified=${String(modelStatus.verified)})`
                : "Not loaded (Keyword-only)"}
            </span>
          </div>
        </div>

        <div style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
          Directory: <code>{modelStatus?.model_dir || "Not configured"}</code>
        </div>
        {modelStatus?.sha256 && (
          <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
            SHA-256: <code>{modelStatus.sha256.slice(0, 16)}…</code>
          </div>
        )}
        <div style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
          Vector Index: {embStats.embedded_files} files embedded · {embStats.pending_files} pending · {embStats.total_chunks} chunks
          {embProgress ? ` · Job: ${embProgress.status} (${embProgress.files_processed} files)` : ""}
        </div>

        {modelStatus?.error && (
          <div className="notice-bar error" style={{ marginTop: "4px" }}>
            <span>{modelStatus.error}</span>
          </div>
        )}

        <div style={{ display: "flex", gap: "8px", flexWrap: "wrap", marginTop: "4px" }}>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={!modelStatus?.loaded}
            onClick={onStartEmbedding}
          >
            Generate Embeddings
          </button>
          <button type="button" className="btn btn-sm" onClick={onPauseEmbedding}>
            Pause
          </button>
          <button type="button" className="btn btn-sm" onClick={onResumeEmbedding}>
            Resume
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={!modelStatus?.loaded}
            onClick={onUnloadModel}
          >
            Unload Model
          </button>
          <button
            type="button"
            className="btn btn-sm btn-danger-outline"
            onClick={onRemoveRegistration}
          >
            Remove Registration
          </button>
        </div>
      </div>

      <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
        <strong style={{ fontSize: "14px" }}>Configure / Import Local ONNX Model</strong>
        <div className="form-grid">
          <div className="form-field">
            <label className="form-label" htmlFor="model-id-input">
              Model Identifier
            </label>
            <input
              id="model-id-input"
              className="field-input"
              value={modelDraft.model_id}
              onChange={(e) =>
                setModelDraft((m) => ({ ...m, model_id: e.target.value }))
              }
              placeholder="BAAI/bge-small-en-v1.5"
            />
          </div>
          <div className="form-field">
            <label className="form-label" htmlFor="model-dir-input">
              Local Model Directory (blank = XDG default)
            </label>
            <input
              id="model-dir-input"
              className="field-input"
              value={modelDraft.model_dir ?? ""}
              onChange={(e) =>
                setModelDraft((m) => ({
                  ...m,
                  model_dir: e.target.value.trim() || null,
                }))
              }
              placeholder="~/.local/share/findora/models/bge-small-en-v1.5"
            />
          </div>
          <div className="form-field">
            <label className="form-label" htmlFor="model-sha-input">
              Expected model.onnx SHA-256 (optional)
            </label>
            <input
              id="model-sha-input"
              className="field-input"
              value={modelDraft.expected_sha256 ?? ""}
              onChange={(e) =>
                setModelDraft((m) => ({
                  ...m,
                  expected_sha256: e.target.value.trim() || null,
                }))
              }
              placeholder="Optional hex SHA-256"
            />
          </div>
          <div className="form-field">
            <label className="form-label" htmlFor="model-pooling-select">
              Pooling Strategy
            </label>
            <select
              id="model-pooling-select"
              className="field-select"
              value={modelDraft.pooling}
              onChange={(e) =>
                setModelDraft((m) => ({
                  ...m,
                  pooling: e.target.value as ModelPooling,
                }))
              }
            >
              <option value="auto">Auto (CLS for BGE, Mean otherwise)</option>
              <option value="cls">CLS Token Pooling</option>
              <option value="mean">Mean Pooling</option>
            </select>
          </div>
          <div className="form-field">
            <label className="form-label" htmlFor="model-prefix-input">
              Query Instruction Prefix (optional)
            </label>
            <input
              id="model-prefix-input"
              className="field-input"
              value={modelDraft.query_prefix ?? ""}
              onChange={(e) =>
                setModelDraft((m) => ({
                  ...m,
                  query_prefix: e.target.value || null,
                }))
              }
              placeholder="Optional query prefix"
            />
          </div>
          <div className="form-field" style={{ justifyContent: "flex-end" }}>
            <label className="check-row">
              <input
                type="checkbox"
                checked={modelDraft.normalize}
                onChange={(e) =>
                  setModelDraft((m) => ({ ...m, normalize: e.target.checked }))
                }
              />
              <span>L2-normalize output vectors</span>
            </label>
          </div>
        </div>

        <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
          <button type="button" className="btn" onClick={onTestModel}>
            Validate & Test Sample Input
          </button>
          <button type="button" className="btn btn-primary" onClick={onSwitchModel}>
            Save, Load & Switch Model
          </button>
        </div>

        {modelTestStatus && (
          <div className={`notice-bar ${modelTestStatus.error ? "error" : "success"}`}>
            <span>
              {modelTestStatus.error
                ? modelTestStatus.error
                : `Validation passed: ${modelTestStatus.model_id} (${modelTestStatus.dimensions}d) passed sample inference.`}
            </span>
          </div>
        )}
      </div>

      <div className="panel-subtle" style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
        <strong>Compatibility Contract:</strong> Required files in directory: <code>model.onnx</code>, <code>tokenizer.json</code>, <code>config.json</code> (<code>hidden_size</code> 64–4096), <code>special_tokens_map.json</code>, and <code>tokenizer_config.json</code>. Supported models include <code>BAAI/bge-small-en-v1.5</code> (384d), <code>all-MiniLM-L6-v2</code> (384d), and <code>intfloat/e5-small-v2</code> (384d).
      </div>
    </div>
  );
}
