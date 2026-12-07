// webview-ui/src/components/McpPanel.tsx
import { useState } from "preact/hooks";

export interface McpServerStatus {
  name: string;
  connected: boolean;
  toolCount?: number;
  error?: string;
}

export interface McpPanelProps {
  servers?: McpServerStatus[];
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

export function McpPanel({ servers = [] }: McpPanelProps): JSX.Element {
  const [showAddForm, setShowAddForm] = useState(false);
  const [name, setName] = useState("");
  const [transport, setTransport] = useState<"stdio" | "sse">("stdio");
  const [command, setCommand] = useState("");
  const [url, setUrl] = useState("");
  const [invalidField, setInvalidField] = useState<
    "name" | "command" | "url" | null
  >(null);

  const resetForm = () => {
    setShowAddForm(false);
    setName("");
    setTransport("stdio");
    setCommand("");
    setUrl("");
    setInvalidField(null);
  };

  const handleSave = () => {
    const trimmedName = name.trim();
    if (!trimmedName) {
      setInvalidField("name");
      return;
    }
    const isSse = transport === "sse";
    if (isSse && !url.trim()) {
      setInvalidField("url");
      return;
    }
    if (!isSse && !command.trim()) {
      setInvalidField("command");
      return;
    }

    const serverCfg = {
      name: trimmedName,
      transport,
      ...(isSse ? { url: url.trim() } : { command: command.trim() }),
    };
    getVsCode().postMessage({
      type: "mcpConfigSave",
      server: serverCfg,
      action: "add",
    });
    resetForm();
  };

  return (
    <>
      {!servers || servers.length === 0 ? (
        <div class="mcp-empty">
          <p>No MCP servers configured.</p>
          <p class="mcp-help">
            Add servers to <code>.champ/config.yaml</code> —{" "}
            <span
              class="mcp-help-link"
              title="Open config file"
              onClick={() =>
                getVsCode().postMessage({ type: "openSettingsRequest" })
              }
            >
              Open config
            </span>
          </p>
          <p class="mcp-help">
            Example: npx @modelcontextprotocol/server-github
          </p>
        </div>
      ) : (
        servers.map((s) => {
          const count = s.toolCount ?? 0;
          const infoText = s.connected
            ? `${count} tool${count !== 1 ? "s" : ""}`
            : s.error
              ? `Error: ${s.error.slice(0, 60)}`
              : "Not connected — check server command in config";
          const reloadTitle = s.connected
            ? "Reload server (full config reload)"
            : "Reconnect server";

          return (
            <div key={s.name} class="mcp-row">
              <span
                class={`mcp-dot ${s.connected ? "mcp-dot-ok" : "mcp-dot-err"}`}
              />
              <span class="mcp-name">{s.name}</span>
              <span class="mcp-info">{infoText}</span>
              <button
                type="button"
                class="mcp-reload"
                title={reloadTitle}
                onClick={() =>
                  getVsCode().postMessage({
                    type: "reloadMcpServer",
                    serverName: s.name,
                  })
                }
              >
                ↺
              </button>
              <button
                type="button"
                class="mcp-reload mcp-remove"
                title="Remove this server"
                onClick={() =>
                  getVsCode().postMessage({
                    type: "mcpConfigSave",
                    server: { name: s.name, transport: "stdio" },
                    action: "delete",
                  })
                }
              >
                ✕
              </button>
            </div>
          );
        })
      )}

      {showAddForm && (
        <div id="mcp-add-form" class="mcp-form">
          <div class="mcp-form-title">New MCP server</div>
          <input
            id="mcp-form-name"
            type="text"
            class="mcp-input"
            placeholder="Server name (e.g. github)"
            value={name}
            style={
              invalidField === "name"
                ? { outline: "1px solid var(--vscode-errorForeground)" }
                : undefined
            }
            onInput={(e) => {
              setName((e.target as HTMLInputElement).value);
              if (invalidField === "name") setInvalidField(null);
            }}
          />
          <select
            class="mcp-input"
            value={transport}
            onChange={(e) =>
              setTransport(
                (e.target as HTMLSelectElement).value as "stdio" | "sse",
              )
            }
          >
            <option value="stdio">stdio — local process</option>
            <option value="sse">sse — remote HTTP</option>
          </select>
          <input
            type="text"
            class="mcp-input mcp-form-cmd"
            placeholder="Command (e.g. npx @modelcontextprotocol/server-github)"
            value={command}
            style={{
              display: transport === "sse" ? "none" : undefined,
              outline:
                invalidField === "command"
                  ? "1px solid var(--vscode-errorForeground)"
                  : undefined,
            }}
            onInput={(e) => {
              setCommand((e.target as HTMLInputElement).value);
              if (invalidField === "command") setInvalidField(null);
            }}
          />
          <input
            type="text"
            class="mcp-input mcp-form-url"
            placeholder="URL (e.g. http://localhost:3000)"
            value={url}
            style={{
              display: transport === "sse" ? undefined : "none",
              outline:
                invalidField === "url"
                  ? "1px solid var(--vscode-errorForeground)"
                  : undefined,
            }}
            onInput={(e) => {
              setUrl((e.target as HTMLInputElement).value);
              if (invalidField === "url") setInvalidField(null);
            }}
          />
          <div class="mcp-form-actions">
            <button type="button" class="mcp-form-save" onClick={handleSave}>
              Save
            </button>
            <button
              type="button"
              class="mcp-form-cancel secondary"
              onClick={resetForm}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      <button
        type="button"
        class="mcp-add-btn"
        title="Add an MCP server"
        onClick={() => setShowAddForm((v) => !v)}
      >
        + Add server
      </button>
    </>
  );
}
