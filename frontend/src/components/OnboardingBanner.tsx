interface OnboardingBannerProps {
  step: number;
  setStep: (step: number) => void;
  rootsCount: number;
  modelLoaded: boolean;
  onAddFolder: () => void;
  onOpenExclusions: () => void;
  onOpenModels: () => void;
  onOpenFolders: () => void;
  onRunExampleQuery: () => void;
  onDismiss: () => void;
}

const STEPS = [
  { id: 1, label: "1. Welcome" },
  { id: 2, label: "2. Folders" },
  { id: 3, label: "3. Exclusions" },
  { id: 4, label: "4. Local AI" },
  { id: 5, label: "5. Indexing" },
  { id: 6, label: "6. First Search" },
];

export function OnboardingBanner({
  step,
  setStep,
  rootsCount,
  modelLoaded,
  onAddFolder,
  onOpenExclusions,
  onOpenModels,
  onOpenFolders,
  onRunExampleQuery,
  onDismiss,
}: OnboardingBannerProps) {
  return (
    <section className="onboarding-card" aria-label="Getting started guide">
      <div className="onboarding-header">
        <div>
          <strong style={{ fontSize: "14px" }}>Welcome to Findora</strong>
          <span style={{ fontSize: "12.5px", color: "var(--text-secondary)", marginLeft: "8px" }}>
            Setup takes under a minute — everything stays local on your computer.
          </span>
        </div>
        <button type="button" className="btn btn-sm" onClick={onDismiss}>
          Dismiss Guide
        </button>
      </div>

      <div className="onboarding-steps">
        {STEPS.map((s) => (
          <button
            key={s.id}
            type="button"
            className={`step-btn${step === s.id ? " active" : ""}`}
            onClick={() => setStep(s.id)}
          >
            {s.label}
          </button>
        ))}
      </div>

      {step === 1 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            Findora indexes only the folders you choose and never uploads files or queries.
          </span>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => setStep(2)}>
            Next: Select Folders →
          </button>
        </div>
      )}

      {step === 2 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            Choose project or document folders to index ({rootsCount} selected so far).
          </span>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-primary btn-sm" onClick={onAddFolder}>
              Add Folder…
            </button>
            <button type="button" className="btn btn-sm" onClick={() => setStep(3)}>
              Next: Exclusions →
            </button>
          </div>
        </div>
      )}

      {step === 3 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            Findora does not silently hide <code>.env</code> or key files. Review and enable exclusions if desired.
          </span>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-sm" onClick={onOpenExclusions}>
              Review Exclusions
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => setStep(4)}>
              Next: Local AI →
            </button>
          </div>
        </div>
      )}

      {step === 4 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            {modelLoaded
              ? "Local embedding model is loaded and verified for semantic search."
              : "Keyword search works right away. Optionally configure a local ONNX model for semantic search."}
          </span>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-sm" onClick={onOpenModels}>
              Configure Local AI
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => setStep(5)}>
              Next: Indexing →
            </button>
          </div>
        </div>
      )}

      {step === 5 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            Track folder scanning and live monitoring in the Folders view.
          </span>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-sm" onClick={onOpenFolders}>
              View Folders
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => setStep(6)}>
              Next: First Search →
            </button>
          </div>
        </div>
      )}

      {step === 6 && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <span style={{ fontSize: "13px", color: "var(--text-secondary)" }}>
            Type a filename or description above, or try an example query, then press <kbd>Enter</kbd> to open or <kbd>Ctrl+K</kbd> for actions.
          </span>
          <div style={{ display: "flex", gap: "8px" }}>
            <button type="button" className="btn btn-sm" onClick={onRunExampleQuery}>
              Try Example Query
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={onDismiss}>
              Finish Guide
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
