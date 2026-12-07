// webview-ui/src/components/ApprovalDialog.tsx

export interface ApprovalPreview {
  content?: string;
  label?: string;
  warning?: string;
  cwd?: string;
  isolation?: string;
  targetPaths?: string[];
  type?: string;
}

export interface ApprovalDialogProps {
  id: string;
  description: string;
  preview?: ApprovalPreview;
  onAllow?: () => void;
  onAllowSession?: () => void;
  onDeny?: () => void;
  onDenyStop?: () => void;
}

function getVsCode(): { postMessage: (msg: unknown) => void } {
  const win = window as unknown as {
    vscode?: { postMessage: (msg: unknown) => void };
    acquireVsCodeApi?: () => { postMessage: (msg: unknown) => void };
  };
  if (typeof win.vscode !== "undefined") {
    return win.vscode;
  }
  if (typeof win.acquireVsCodeApi === "function") {
    return win.acquireVsCodeApi();
  }
  return { postMessage: () => {} };
}

export function ApprovalDialog({
  id,
  description,
  preview,
  onAllow,
  onAllowSession,
  onDeny,
  onDenyStop,
}: ApprovalDialogProps): JSX.Element {
  const hasMeta =
    Boolean(preview?.cwd) ||
    Boolean(preview?.isolation) ||
    Boolean(preview?.targetPaths && preview.targetPaths.length > 0);

  return (
    <div class="approval-dialog">
      <div class="approval-desc">{description}</div>

      {preview && preview.content && (
        <div class="approval-preview">
          {preview.label && (
            <div class="approval-preview-label">{preview.label}</div>
          )}
          {preview.warning && (
            <div class="approval-warning">{`⚠ ${preview.warning}`}</div>
          )}
          {hasMeta && (
            <div class="approval-meta">
              {preview.targetPaths && preview.targetPaths.length > 0 && (
                <div class="approval-meta-row">
                  <span class="approval-meta-key">Target</span>
                  <span class="approval-meta-val">
                    {preview.targetPaths.join(", ")}
                  </span>
                </div>
              )}
              {preview.cwd && (
                <div class="approval-meta-row">
                  <span class="approval-meta-key">Working dir</span>
                  <span class="approval-meta-val">{preview.cwd}</span>
                </div>
              )}
              {preview.isolation && (
                <div class="approval-meta-row">
                  <span class="approval-meta-key">Isolation</span>
                  <span class="approval-meta-val">{preview.isolation}</span>
                </div>
              )}
            </div>
          )}

          {preview.type === "diff" && (
            <div class="approval-preview-diff">
              {preview.content.split("\n").map((line, i) => {
                if (line.startsWith("-")) {
                  return (
                    <span key={i} class="diff-line del">
                      {line}
                    </span>
                  );
                }
                if (line.startsWith("+")) {
                  return (
                    <span key={i} class="diff-line add">
                      {line}
                    </span>
                  );
                }
                if (line.trim() !== "") {
                  return (
                    <span key={i} class="diff-line">
                      {line}
                    </span>
                  );
                }
                return <br key={i} />;
              })}
            </div>
          )}

          {preview.type === "command" && (
            <pre class="approval-preview-cmd">
              <code>{preview.content}</code>
            </pre>
          )}
        </div>
      )}

      <div class="approval-btns">
        <button
          type="button"
          class="approval-allow"
          onClick={() => {
            getVsCode().postMessage({
              type: "approvalResponse",
              id,
              approved: true,
            });
            onAllow?.();
          }}
        >
          Allow
        </button>
        <button
          type="button"
          class="approval-allow-session"
          onClick={() => {
            getVsCode().postMessage({
              type: "approvalResponse",
              id,
              approved: true,
            });
            onAllowSession?.();
          }}
        >
          Allow for Session
        </button>
        <button
          type="button"
          class="approval-deny"
          onClick={() => {
            getVsCode().postMessage({
              type: "approvalResponse",
              id,
              approved: false,
            });
            onDeny?.();
          }}
        >
          Deny
        </button>
        <button
          type="button"
          class="approval-deny-stop"
          onClick={() => {
            const vscode = getVsCode();
            vscode.postMessage({
              type: "approvalResponse",
              id,
              approved: false,
            });
            vscode.postMessage({ type: "cancelRequest" });
            onDenyStop?.();
          }}
        >
          Deny &amp; Stop
        </button>
      </div>
    </div>
  );
}
