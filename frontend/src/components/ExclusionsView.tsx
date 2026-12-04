import type {
  ExclusionConfig,
  ExclusionRule,
  ExclusionRuleType,
} from "../types";

interface ExclusionsViewProps {
  rules: ExclusionRule[];
  newRuleType: ExclusionRuleType;
  setNewRuleType: (t: ExclusionRuleType) => void;
  newRulePattern: string;
  setNewRulePattern: (p: string) => void;
  newRuleCase: boolean;
  setNewRuleCase: (c: boolean) => void;
  rulePreview: string[] | null;
  recPreview: ExclusionConfig | null;
  setRecPreview: (c: ExclusionConfig | null) => void;
  onReviewRecommended: () => void;
  onConfirmRecommended: () => void;
  onPreviewRule: () => void;
  onAddRule: () => void;
  onToggleRule: (id: string) => void;
  onRemoveRule: (id: string) => void;
  onApplyAndUpdateIndex: () => void;
}

export function ExclusionsView({
  rules,
  newRuleType,
  setNewRuleType,
  newRulePattern,
  setNewRulePattern,
  newRuleCase,
  setNewRuleCase,
  rulePreview,
  recPreview,
  setRecPreview,
  onReviewRecommended,
  onConfirmRecommended,
  onPreviewRule,
  onAddRule,
  onToggleRule,
  onRemoveRule,
  onApplyAndUpdateIndex,
}: ExclusionsViewProps) {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "14px" }}>
      <div className="notice-bar warning">
        <span>
          <strong>Sensitive-File Notice:</strong> Findora has no silent default exclusions. Files like <code>.env</code>, <code>*.pem</code>, <code>*.key</code>, and <code>id_rsa</code> will be indexed unless you explicitly add or enable exclusion rules.
        </span>
      </div>

      <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
        <button type="button" className="btn" onClick={onReviewRecommended}>
          Review Recommended Exclusions
        </button>
        <button type="button" className="btn btn-primary" onClick={onApplyAndUpdateIndex}>
          Apply & Update Index
        </button>
      </div>

      {recPreview && (
        <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
          <strong style={{ fontSize: "13.5px" }}>
            Confirm Recommended Exclusions ({recPreview.rules.length} rules)
          </strong>
          <div style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
            Includes build caches (<code>.git</code>, <code>node_modules</code>, <code>target</code>, <code>.venv</code>) and common secret files (<code>.env</code>, <code>.env.*</code>, <code>*.pem</code>, <code>*.key</code>, <code>credentials.json</code>, <code>id_rsa</code>, <code>id_ed25519</code>).
          </div>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-primary btn-sm" onClick={onConfirmRecommended}>
              Confirm & Apply Recommended Rules
            </button>
            <button type="button" className="btn btn-sm" onClick={() => setRecPreview(null)}>
              Cancel
            </button>
          </div>
        </div>
      )}

      <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
        <strong style={{ fontSize: "13.5px" }}>Add Custom Exclusion Rule</strong>
        <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
          <select
            className="field-select"
            aria-label="Rule type"
            value={newRuleType}
            onChange={(e) => setNewRuleType(e.target.value as ExclusionRuleType)}
          >
            <option value="file_name">File Name</option>
            <option value="dir_name">Directory Name</option>
            <option value="extension">Extension</option>
            <option value="glob">Glob Pattern (* / ?)</option>
            <option value="exact_path">Exact Relative Path</option>
          </select>
          <input
            className="field-input"
            style={{ flex: 1, minWidth: "200px" }}
            value={newRulePattern}
            onChange={(e) => setNewRulePattern(e.target.value)}
            placeholder="e.g. .env, *.log, secrets/, private/keys.txt"
            aria-label="Rule pattern"
          />
          <label className="check-row">
            <input
              type="checkbox"
              checked={newRuleCase}
              onChange={(e) => setNewRuleCase(e.target.checked)}
            />
            <span>Case-sensitive</span>
          </label>
          <button type="button" className="btn btn-sm" onClick={onPreviewRule}>
            Preview
          </button>
          <button type="button" className="btn btn-primary btn-sm" onClick={onAddRule}>
            Add Rule
          </button>
        </div>

        {rulePreview !== null && (
          <div className="panel-subtle" style={{ fontSize: "12.5px" }}>
            {rulePreview.length === 0
              ? "Preview: no files in currently indexed folders match this rule."
              : `Preview (${rulePreview.length} match${rulePreview.length === 1 ? "" : "es"}): ${rulePreview.slice(0, 6).join(", ")}`}
          </div>
        )}
      </div>

      {rules.length === 0 ? (
        <div className="panel-subtle" style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
          <strong>No exclusion rules active.</strong> All files in your selected folders (including <code>.env</code> and config files) will be indexed.
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
          {rules.map((r) => (
            <div
              key={r.id}
              className="panel"
              style={{
                padding: "9px 12px",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "10px",
              }}
            >
              <div style={{ fontSize: "13px", minWidth: 0 }}>
                <span className="status-badge" style={{ marginRight: "8px" }}>
                  {r.rule_type}
                </span>
                <code>{r.pattern}</code>
                {r.description && (
                  <span style={{ color: "var(--text-muted)", marginLeft: "8px" }}>
                    — {r.description}
                  </span>
                )}
              </div>
              <div style={{ display: "flex", gap: "6px", flexShrink: 0 }}>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => onToggleRule(r.id)}
                >
                  {r.enabled ? "Enabled" : "Disabled"}
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-danger-outline"
                  onClick={() => onRemoveRule(r.id)}
                >
                  Remove
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
