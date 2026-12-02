/**
 * TeamPanel: VS Code WebviewPanel for the agent team control room.
 *
 * Shows live execution state: agent roster, streaming output, shared plan,
 * and metrics. Users can stop runs, skip blocked agents, and retry failures.
 */
import * as vscode from "vscode";
import type { TeamRunState } from "../agent/team-definition";

export type TeamPanelMessage =
  | { type: "teamStop" }
  | { type: "teamSkipAgent"; agentId: string }
  | { type: "teamRetryAgent"; agentId: string }
  | { type: "teamPause" }
  | { type: "teamResume" }
  | { type: "rerunTeam"; runId: string };

export class TeamPanel {
  private panel: vscode.WebviewPanel;
  private messageHandler: ((msg: TeamPanelMessage) => void) | undefined;
  private _disposed = false;

  constructor(extensionUri: vscode.Uri, teamName: string) {
    this.panel = vscode.window.createWebviewPanel(
      "champ.teamPanel",
      `👥 ${teamName}`,
      vscode.ViewColumn.One,
      {
        enableScripts: true,
        retainContextWhenHidden: true,
        localResourceRoots: [extensionUri],
      },
    );
    this.panel.webview.html = this.renderHtml(teamName);
    this.panel.webview.onDidReceiveMessage((msg: TeamPanelMessage) => {
      this.messageHandler?.(msg);
    });
    this.panel.onDidDispose(() => {
      this._disposed = true;
    });
  }

  onMessage(handler: (msg: TeamPanelMessage) => void): void {
    this.messageHandler = handler;
  }

  update(state: TeamRunState): void {
    if (this._disposed) return;
    void this.panel.webview.postMessage({ type: "teamUpdate", state });
  }

  streamChunk(agentId: string, chunk: string): void {
    if (this._disposed) return;
    void this.panel.webview.postMessage({
      type: "agentStream",
      agentId,
      chunk,
    });
  }

  setTitle(title: string): void {
    if (this._disposed) return;
    this.panel.title = `👥 ${title}`;
  }

  showCostEstimate(estimate: {
    agentCount: number;
    estimatedTokens: number;
    estimatedCostUsd: string;
    teamName: string;
  }): void {
    if (this._disposed) return;
    void this.panel.webview.postMessage({
      type: "teamCostEstimate",
      ...estimate,
    });
  }

  setRunId(runId: string): void {
    if (this._disposed) return;
    void this.panel.webview.postMessage({ type: "teamSetRunId", runId });
  }

  dispose(): void {
    this._disposed = true;
    this.panel.dispose();
  }

  get isDisposed(): boolean {
    return this._disposed;
  }

  private renderHtml(teamName: string): string {
    const nonce =
      Math.random().toString(36).slice(2) + Math.random().toString(36).slice(2);
    const cspSource = this.panel.webview.cspSource ?? "vscode-resource:";
    return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; connect-src ${cspSource} https:; script-src 'nonce-${nonce}'; style-src 'unsafe-inline';">
<style>
*{box-sizing:border-box;margin:0;padding:0}
body{font-family:var(--vscode-font-family);font-size:13px;background:var(--vscode-editor-background);color:var(--vscode-foreground);display:flex;flex-direction:column;height:100vh;overflow:hidden}
/* Toolbar */
.tb{display:flex;align-items:center;gap:8px;padding:8px 12px;border-bottom:1px solid var(--vscode-panel-border);background:var(--vscode-sideBarSectionHeader-background);flex-shrink:0}
.tb-title{flex:1;font-weight:700;font-size:14px}
.tb-meta{font-size:11px;opacity:.65}
.btn{padding:3px 10px;border:1px solid var(--vscode-panel-border);border-radius:3px;cursor:pointer;font-size:11px;background:var(--vscode-button-secondaryBackground);color:var(--vscode-button-secondaryForeground)}
.btn-stop{background:var(--vscode-errorForeground);color:#fff;border-color:transparent}
/* Main layout */
.main{display:flex;flex:1;overflow:hidden}
/* Roster */
.roster{width:220px;flex-shrink:0;border-right:1px solid var(--vscode-panel-border);display:flex;flex-direction:column;overflow-y:auto}
.ra{padding:8px 10px;cursor:pointer;border-bottom:1px solid var(--vscode-panel-border);transition:background .1s}
.ra:hover,.ra.active{background:var(--vscode-list-activeSelectionBackground)}
.ra-name{font-weight:600;font-size:12px;display:flex;align-items:center;gap:6px}
.ra-status{font-size:10px;opacity:.6;margin-top:2px;text-transform:uppercase}
.ra-warn{font-size:10px;color:var(--vscode-editorWarning-foreground);margin-top:2px}
.dot{width:8px;height:8px;border-radius:50%;flex-shrink:0}
.dot-pending{background:var(--vscode-disabledForeground)}
.dot-running{background:var(--vscode-progressBar-background);animation:pulse 1s infinite}
.dot-done{background:#4ec9b0}
.dot-failed{background:var(--vscode-errorForeground)}
.dot-skipped{background:var(--vscode-disabledForeground);opacity:.35}
.dot-blocked,.dot-partial{background:var(--vscode-editorWarning-foreground);animation:pulse 1s infinite}
.dot-budget_exhausted{background:var(--vscode-errorForeground)}
@keyframes pulse{0%,100%{opacity:1}50%{opacity:.3}}
.ra-acts{display:flex;gap:4px;margin-top:5px;padding:2px 0}
.ra-act{font-size:10px;padding:1px 6px;background:none;border:1px solid var(--vscode-panel-border);border-radius:3px;cursor:pointer;color:var(--vscode-foreground)}
.ra-act-btn{padding:2px 8px;font-size:10px;border:1px solid var(--vscode-panel-border);border-radius:3px;cursor:pointer;background:transparent;color:var(--vscode-foreground)}
.ra-act-btn:hover{background:var(--vscode-list-hoverBackground)}
.ra-act-retry{border-color:var(--vscode-progressBar-background);color:var(--vscode-progressBar-background)}
/* Metrics strip */
.metrics{padding:8px 10px;border-top:1px solid var(--vscode-panel-border);font-size:10px;opacity:.7;margin-top:auto}
.mrow{display:flex;justify-content:space-between;margin-bottom:1px}
/* Output pane */
.out{flex:1;display:flex;flex-direction:column;overflow:hidden}
.out-hdr{padding:6px 12px;background:var(--vscode-sideBarSectionHeader-background);border-bottom:1px solid var(--vscode-panel-border);font-size:11px;font-weight:600;flex-shrink:0}
.out-body{flex:1;overflow-y:auto;padding:10px 14px;font-family:var(--vscode-editor-font-family,monospace);font-size:12px;white-space:pre-wrap;word-break:break-word;line-height:1.6}
/* Shared plan */
.plan{padding:8px 12px;border-top:1px solid var(--vscode-panel-border);font-size:11px;max-height:140px;overflow-y:auto;flex-shrink:0}
.plan-title{font-weight:600;margin-bottom:4px;opacity:.6;font-size:10px;text-transform:uppercase}
.pi{display:flex;gap:6px;margin:2px 0}
/* Blocked banner */
.blocked-banner{background:var(--vscode-inputValidation-warningBackground,rgba(255,200,0,.15));border:1px solid var(--vscode-inputValidation-warningBorder,#ff0);padding:8px 12px;margin:8px;border-radius:4px;font-size:12px}
/* DAG pane */
.dag-pane{padding:10px 12px;border-top:1px solid var(--vscode-panel-border);flex-shrink:0;overflow-x:auto;display:none}
.dag-title{font-size:10px;font-weight:600;text-transform:uppercase;opacity:.5;margin-bottom:6px}
.dag-svg text{font-family:var(--vscode-font-family);font-size:10px;fill:var(--vscode-foreground);pointer-events:none}
.dag-node-rect{rx:4;ry:4;stroke-width:1.5;cursor:pointer;fill:var(--vscode-editor-background)}
.dag-node-running .dag-node-rect{animation:dag-pulse 1s ease-in-out infinite}
@keyframes dag-pulse{0%,100%{stroke-opacity:1}50%{stroke-opacity:.3}}
</style>
</head>
<body>
<div id="costBanner" style="display:none;padding:5px 12px;font-size:11px;
  background:var(--vscode-inputValidation-infoBackground,rgba(0,128,255,.12));
  border-bottom:1px solid var(--vscode-panel-border);
  color:var(--vscode-foreground);"></div>
<div class="tb">
  <span class="tb-title">👥 ${this.escHtml(teamName)}</span>
  <span class="tb-meta" id="meta">Starting…</span>
  <button class="btn btn-stop" id="stopBtn" onclick="stop()">■ Stop</button>
  <button class="btn" id="pauseBtn" onclick="pauseRun()" style="display:none" title="Pause after current group">⏸ Pause</button>
  <button class="btn" id="resumeBtn" onclick="resumeRun()" style="display:none" title="Resume run">▶ Resume</button>
  <button class="btn" id="rerunBtn" onclick="rerunRun()" style="display:none" title="Re-run with same task">↺ Re-run</button>
</div>
<div class="main">
  <div class="roster" id="roster"></div>
  <div class="out">
    <div class="out-hdr" id="outHdr">Select an agent to view output</div>
    <div class="out-body" id="outBody"></div>
    <div class="plan" id="plan" style="display:none">
      <div class="plan-title">Shared plan</div>
      <div id="planItems"></div>
    </div>
  </div>
</div>
<div class="dag-pane" id="dagPane">
  <div class="dag-title">Execution graph</div>
  <svg id="dagSvg" xmlns="http://www.w3.org/2000/svg"></svg>
</div>
<script nonce="${nonce}">
const vscode = acquireVsCodeApi();
let state = null;
let sel = null;
const streams = {};
let currentRunId = null;

const DOTS = {pending:'dot-pending',running:'dot-running',done:'dot-done',failed:'dot-failed',skipped:'dot-skipped',blocked:'dot-blocked',partial:'dot-partial',budget_exhausted:'dot-budget_exhausted'};
const ICONS = {pending:'○',running:'●',done:'✓',failed:'✗',skipped:'⊘',blocked:'⚠',partial:'◐',budget_exhausted:'$'};

function stop() { vscode.postMessage({type:'teamStop'}); }
function skipAgent(id,e) { e.stopPropagation(); vscode.postMessage({type:'teamSkipAgent',agentId:id}); }
function retryAgent(id,e) { e.stopPropagation(); vscode.postMessage({type:'teamRetryAgent',agentId:id}); }
function pauseRun() { vscode.postMessage({type:'teamPause'}); }
function resumeRun() { vscode.postMessage({type:'teamResume'}); }
function rerunRun() {
  if (currentRunId) vscode.postMessage({type:'rerunTeam', runId:currentRunId});
}

function esc(s) {
  return String(s??'').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
}

function renderRoster() {
  if (!state) return;
  const r = document.getElementById('roster');
  r.innerHTML = '';
  for (const a of state.agents) {
    const elapsed = a.startTime
      ? a.endTime
        ? ((a.endTime - a.startTime)/1000).toFixed(1)+'s'
        : ((Date.now() - a.startTime)/1000).toFixed(0)+'s'
      : '';
    const div = document.createElement('div');
    div.className = 'ra' + (sel===a.id?' active':'');
    div.onclick = () => selectAgent(a.id);
    const modelMeta = [a.provider && a.model ? a.provider + '/' + a.model : (a.model || ''), a.tokenCount ? a.tokenCount.toLocaleString() + 'tk' : '', a.costUsd !== undefined ? (a.costUsd < 0.001 && a.costUsd > 0 ? '<$0.001' : '$' + a.costUsd.toFixed(3)) : ''].filter(Boolean).join(' · ');
    const toolOrReason = a.currentTool ? 'tool: ' + a.currentTool : (a.skipReason || a.blockedReason || '');
    div.innerHTML =
      '<div class="ra-name"><span class="dot '+(DOTS[a.status]||'')+'"></span>'
      +esc(a.name)
      +(elapsed?'<span style="margin-left:auto;opacity:.55;font-size:10px">'+esc(elapsed)+'</span>':'')
      +'</div>'
      +'<div class="ra-status">'+esc(a.status)+(a.retryCount>0?' · retry '+a.retryCount:'')+'</div>'
      +(modelMeta?'<div class="ra-status" style="text-transform:none;opacity:.75">'+esc(modelMeta)+'</div>':'')
      +(toolOrReason?'<div class="ra-warn">'+esc(toolOrReason)+'</div>':'')
      +(a.validationWarnings&&a.validationWarnings.length?'<div class="ra-warn">⚠ '+a.validationWarnings.length+' warning(s)</div>':'');
    if (a.status==='blocked') {
      const acts = document.createElement('div');
      acts.className = 'ra-acts';
      const skipBtn = document.createElement('button');
      skipBtn.className = 'ra-act-btn';
      skipBtn.textContent = 'Skip';
      skipBtn.title = 'Skip this agent and continue with remaining agents';
      skipBtn.onclick = (e) => skipAgent(a.id, e);
      const retryBtn = document.createElement('button');
      retryBtn.className = 'ra-act-btn ra-act-retry';
      retryBtn.textContent = 'Retry';
      retryBtn.title = 'Retry with additional context';
      retryBtn.onclick = (e) => retryAgent(a.id, e);
      acts.append(skipBtn, retryBtn);
      div.append(acts);
    } else if (a.status==='failed') {
      const acts = document.createElement('div');
      acts.className = 'ra-acts';
      const hint = document.createElement('span');
      hint.style.cssText='font-size:10px;opacity:.5;font-style:italic';
      hint.textContent = '✗ Failed — resume via Champ: Resume Team Run';
      acts.append(hint);
      div.append(acts);
    }
    r.append(div);
  }
  const done = state.agents.filter(a=>a.status==='done').length;
  const total = state.agents.length;
  const elapsed = state.startTime ? ((Date.now()-state.startTime)/1000).toFixed(0)+'s' : '—';
  const m = document.createElement('div');
  m.className='metrics';
  const budgetRow = state.tokenBudget && state.tokenBudget > 0
    ? '<div class="mrow"><span>Budget</span><span style="color:'
        + (state.totalTokens >= state.tokenBudget ? 'var(--vscode-errorForeground)'
           : state.totalTokens >= state.tokenBudget * 0.8 ? 'var(--vscode-editorWarning-foreground)'
           : 'inherit') + '">'
        + (state.totalTokens||0).toLocaleString() + ' / ' + state.tokenBudget.toLocaleString()
        + '</span></div>'
    : '';
  const totalCost = state.agents.reduce((sum, a) => sum + (a.costUsd || 0), 0);
  const costText = totalCost > 0 ? (totalCost < 0.001 ? '<$0.001' : '$' + totalCost.toFixed(4)) : '$0.00';
  m.innerHTML='<div class="mrow"><span>Agents</span><span>'+done+'/'+total+'</span></div>'
    +'<div class="mrow"><span>Time</span><span>'+elapsed+'</span></div>'
    +'<div class="mrow"><span>Tokens</span><span>'+(state.totalTokens||0).toLocaleString()+'</span></div>'
    +budgetRow
    +'<div class="mrow"><span>Cost</span><span>'+costText+'</span></div>';
  r.append(m);
}

function selectAgent(id) {
  sel = id;
  renderRoster();
  renderOutput();
}

function renderOutput() {
  if (!state||!sel) return;
  const a = state.agents.find(x=>x.id===sel);
  if (!a) return;
  document.getElementById('outHdr').textContent = a.name+' — '+a.status;
  const body = document.getElementById('outBody');
  if (a.status==='blocked' || (a.status==='skipped' && (a.skipReason || a.blockedReason))) {
    const label = a.status === 'blocked' ? '⚠ BLOCKED' : '⊘ SKIPPED';
    body.innerHTML='<div class="blocked-banner"><strong>'+label+'</strong><br>'+esc(a.skipReason||a.blockedReason||'Agent did not run')+'</div>';
    return;
  }
  body.textContent = streams[sel] || a.output || '(no output yet)';
}

function renderPlan() {
  if (!state) return;
  const snap = state.sharedMemorySnapshot||{};
  const planKey = Object.keys(snap).find(k=>k==='plan'||k.includes('plan'));
  const panel = document.getElementById('plan');
  if (!planKey) { panel.style.display='none'; return; }
  let assignments;
  try {
    const parsed = JSON.parse(snap[planKey]||'{}');
    assignments = parsed.assignments||parsed.tasks||parsed;
  } catch { panel.style.display='none'; return; }
  if (!assignments||typeof assignments!=='object') { panel.style.display='none'; return; }
  panel.style.display='';
  const items = document.getElementById('planItems');
  items.innerHTML='';
  const statMap={};
  for (const a of (state.agents||[])) statMap[a.id]=a.status;
  for (const [k,v] of Object.entries(assignments)) {
    if (!v) continue;
    const d=document.createElement('div'); d.className='pi';
    const status=statMap[k]||'pending';
    d.innerHTML='<span>'+(ICONS[status]||'○')+'</span><span>'+esc(k)+'</span><span style="opacity:.55"> — '+esc(String(v).slice(0,70))+'</span>';
    items.append(d);
  }
}

function updateMeta() {
  if (!state) return;
  const STATUS_TEXT={running:'Running…',paused:'Paused — agent blocked',completed:'✓ Completed',failed:'Failed',stopped:'Stopped'};
  document.getElementById('meta').textContent=STATUS_TEXT[state.status]||state.status;
  document.getElementById('stopBtn').style.display=['completed','stopped'].includes(state.status)?'none':'';
  const isRunning = state.status === 'running';
  const isPaused = state.status === 'paused';
  const isDone = ['completed','stopped','failed'].includes(state.status);
  document.getElementById('pauseBtn').style.display = isRunning ? '' : 'none';
  document.getElementById('resumeBtn').style.display = isPaused ? '' : 'none';
  document.getElementById('rerunBtn').style.display = isDone ? '' : 'none';
}

function renderDag() {
  if (!state || state.agents.length === 0) {
    document.getElementById('dagPane').style.display = 'none';
    return;
  }
  document.getElementById('dagPane').style.display = '';
  const svg = document.getElementById('dagSvg');
  svg.innerHTML = '';
  const NW = 156, NH = 48, CGAP = 28, RGAP = 26;
  const SCOLOR = {
    pending: 'var(--vscode-disabledForeground)',
    running: 'var(--vscode-progressBar-background)',
    done: '#4ec9b0',
    failed: 'var(--vscode-errorForeground)',
    budget_exhausted: 'var(--vscode-errorForeground)',
    skipped: 'var(--vscode-disabledForeground)',
    blocked: 'var(--vscode-editorWarning-foreground)',
    partial: 'var(--vscode-editorWarning-foreground)'
  };
  const agents = state.agents;
  const byId = {};
  const inDeg = {};
  const adj = {};
  for (const a of agents) { byId[a.id] = a; inDeg[a.id] = 0; adj[a.id] = []; }
  for (const a of agents) {
    for (const d of (a.dependsOn || [])) {
      if (byId[d]) { adj[d].push(a.id); inDeg[a.id]++; }
    }
  }
  const layers = [];
  let frontier = agents.filter(a => inDeg[a.id] === 0).map(a => a.id);
  const visited = new Set();
  while (frontier.length > 0) {
    layers.push(frontier);
    const next = [];
    for (const id of frontier) {
      visited.add(id);
      for (const n of (adj[id] || [])) {
        inDeg[n]--;
        if (inDeg[n] === 0) next.push(n);
      }
    }
    frontier = next;
  }
  const remaining = agents.filter(a => !visited.has(a.id)).map(a => a.id);
  if (remaining.length > 0) layers.push(remaining);

  const pos = {};
  let maxCols = 1;
  layers.forEach((layer, rIdx) => {
    if (layer.length > maxCols) maxCols = layer.length;
    layer.forEach((id, cIdx) => {
      pos[id] = { x: 10 + cIdx * (NW + CGAP), y: 10 + rIdx * (NH + RGAP) };
    });
  });
  const svgW = maxCols * (NW + CGAP) - CGAP + 20;
  const svgH = layers.length * (NH + RGAP) - RGAP + 20;
  svg.setAttribute('width', String(svgW));
  svg.setAttribute('height', String(svgH));
  svg.setAttribute('viewBox', '0 0 ' + svgW + ' ' + svgH);
  const NS = 'http://www.w3.org/2000/svg';

  for (const a of agents) {
    for (const d of (a.dependsOn || [])) {
      if (!pos[d] || !pos[a.id]) continue;
      const p1 = pos[d], p2 = pos[a.id];
      const x1 = p1.x + NW / 2, y1 = p1.y + NH;
      const x2 = p2.x + NW / 2, y2 = p2.y;
      const midY = (y1 + y2) / 2;
      const upFail = ['failed','blocked','budget_exhausted','skipped'].includes(byId[d].status);
      const path = document.createElementNS(NS, 'path');
      path.setAttribute('d', 'M ' + x1 + ' ' + y1 + ' C ' + x1 + ' ' + midY + ', ' + x2 + ' ' + midY + ', ' + x2 + ' ' + y2);
      path.setAttribute('fill', 'none');
      path.setAttribute('stroke', upFail ? 'var(--vscode-errorForeground)' : 'var(--vscode-descriptionForeground)');
      path.setAttribute('stroke-width', upFail ? '2' : '1.5');
      if (upFail) path.setAttribute('stroke-dasharray', '4 3');
      svg.appendChild(path);
    }
  }

  agents.forEach((agent) => {
    const p = pos[agent.id];
    if (!p) return;
    const color = SCOLOR[agent.status] || SCOLOR.pending;
    const g = document.createElementNS(NS, 'g');
    g.setAttribute('class', 'dag-node' + (agent.status === 'running' ? ' dag-node-running' : ''));
    g.setAttribute('transform', 'translate(' + p.x + ',' + p.y + ')');
    g.style.cursor = 'pointer';
    g.addEventListener('click', () => selectAgent(agent.id));
    const rect = document.createElementNS(NS, 'rect');
    rect.setAttribute('class', 'dag-node-rect');
    rect.setAttribute('width', String(NW));
    rect.setAttribute('height', String(NH));
    rect.setAttribute('rx', '4');
    rect.setAttribute('ry', '4');
    rect.setAttribute('stroke', color);
    g.appendChild(rect);
    const title = document.createElementNS(NS, 'text');
    title.setAttribute('x', String(NW / 2));
    title.setAttribute('y', '16');
    title.setAttribute('text-anchor', 'middle');
    title.setAttribute('font-weight', '600');
    title.textContent = agent.name.slice(0, 20);
    g.appendChild(title);
    const sub = document.createElementNS(NS, 'text');
    sub.setAttribute('x', String(NW / 2));
    sub.setAttribute('y', '30');
    sub.setAttribute('text-anchor', 'middle');
    sub.setAttribute('opacity', '0.75');
    sub.textContent = (agent.status + (agent.retryCount ? ' r' + agent.retryCount : '') + (agent.tokenCount ? ' · ' + agent.tokenCount + 'tk' : '')).slice(0, 24);
    g.appendChild(sub);
    const info = agent.currentTool ? 'tool: ' + agent.currentTool : (agent.skipReason || agent.blockedReason || agent.model || '');
    if (info) {
      const line3 = document.createElementNS(NS, 'text');
      line3.setAttribute('x', String(NW / 2));
      line3.setAttribute('y', '42');
      line3.setAttribute('text-anchor', 'middle');
      line3.setAttribute('opacity', '0.65');
      line3.textContent = info.slice(0, 24);
      g.appendChild(line3);
    }
    svg.appendChild(g);
  });
}

window.addEventListener('message', e => {
  const msg = e.data;
  if (msg.type==='teamUpdate') {
    state = msg.state;
    if (!sel) {
      const running = state.agents.find(a=>a.status==='running');
      if (running) sel = running.id;
      else if (state.agents.length) sel = state.agents[0].id;
    }
    renderRoster(); renderOutput(); renderPlan(); updateMeta(); renderDag();
  } else if (msg.type==='agentStream') {
    streams[msg.agentId]=(streams[msg.agentId]||'')+msg.chunk;
    if (sel===msg.agentId) renderOutput();
  } else if (msg.type==='teamCostEstimate') {
    const banner = document.getElementById('costBanner');
    if (banner) {
      banner.textContent = 'Estimated: ' + msg.agentCount + ' agent(s) · ~'
        + msg.estimatedTokens.toLocaleString() + ' tokens · ' + msg.estimatedCostUsd;
      banner.style.display = '';
    }
    return;
  } else if (msg.type==='teamSetRunId') { currentRunId = msg.runId; return; }
});
</script>
</body>
</html>`;
  }

  /** HTML-escape a string for safe injection into the panel title. */
  private escHtml(s: string): string {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
}
