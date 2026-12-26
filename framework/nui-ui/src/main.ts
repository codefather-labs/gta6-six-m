import "./styles.css";
import type { NuiEnvelope } from "./protocol";
import { formatMoney, initialNuiState, reduceNuiState, type NuiViewState } from "./state";

let state: NuiViewState = initialNuiState();
let socket: WebSocket | null = null;
let mounted = false;

function resolveIpcUrl(): string {
  const params = new URLSearchParams(window.location.search);
  const base = params.get("ipc") ?? "ws://127.0.0.1:7780/nui";
  const token = params.get("token");
  if (token && !base.includes("token=")) {
    const sep = base.includes("?") ? "&" : "?";
    return `${base}${sep}token=${encodeURIComponent(token)}`;
  }
  return base;
}

function sendIpc(env: NuiEnvelope): void {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(env));
  }
}

/**
 * Mounts the NUI shell ONCE so form inputs (`#chat-input`, `#first-name`, `#last-name`)
 * NEVER lose focus or cursor position during 20Hz HUD/chat updates.
 */
function mountShell(): void {
  const root = document.getElementById("nui-root");
  if (!root || mounted) return;
  mounted = true;

  root.innerHTML = `
    <div class="nui-layer">
      <div id="nameplates-layer" class="nameplates-layer" aria-label="Remote Overhead Nameplates" style="position:fixed;inset:0;pointer-events:none;overflow:hidden;z-index:20;"></div>
      <section class="panel chat-panel" aria-label="RP Chat">
        <header class="panel-header">
          <span>LEONIDA RP CHAT</span>
          <span class="badge" id="nui-status-badge">OFFLINE</span>
        </header>
        <div class="chat-lines" id="chat-lines"></div>
        <form id="chat-form" class="chat-form">
          <input id="chat-input" type="text" placeholder="Message or /me /do /ooc /pay ..." autocomplete="off" />
          <button type="submit">Send</button>
        </form>
      </section>

      <section class="panel hud-panel" aria-label="Player HUD">
        <div class="hud-top">
          <span class="adapter-pill" id="nui-adapter-pill">sixm</span>
          <span class="nearby-pill" id="nui-nearby-pill">Nearby: 0 · 0ms</span>
          <span class="nearby-pill" id="nui-voice-pill">MIC: Normal</span>
        </div>
        <div id="hud-body"></div>
        <div class="hud-actions">
          <button id="btn-inv" type="button">Inventory (I)</button>
          <button id="btn-score" type="button">Players (Tab)</button>
          <button id="btn-dbg" type="button">IPC Debug</button>
        </div>
      </section>

      <section class="panel killfeed-panel" id="killfeed-stack" aria-label="Killfeed" style="display:none;position:fixed;top:16px;right:16px;width:300px"></section>

      <section class="panel scoreboard-panel" id="scoreboard-panel" aria-label="Scoreboard" style="display:none;position:fixed;top:80px;left:50%;transform:translateX(-50%);width:420px">
        <header class="panel-header"><span>VICE CITY PLAYERS (TAB)</span><span id="scoreboard-count">0</span></header>
        <ul class="inv-list" id="scoreboard-list"></ul>
      </section>

      <div id="resource-frames" aria-label="Sandboxed Resource NUI Frames"></div>

      <section class="panel char-modal" id="char-modal" aria-label="Character Selection" style="display:none">
        <header class="panel-header"><span>CHARACTER SELECT</span></header>
        <div class="char-list" id="char-list"></div>
        <form id="create-char-form" class="create-char-form">
          <input id="first-name" placeholder="First Name" required />
          <input id="last-name" placeholder="Last Name" required />
          <button type="submit">Create Character</button>
        </form>
      </section>

      <section class="panel inv-panel" id="inv-panel" aria-label="Inventory" style="display:none">
        <header class="panel-header">
          <span>INVENTORY</span>
          <span id="inv-weight">0.0 / 0.0 kg</span>
        </header>
        <ul class="inv-list" id="inv-list"></ul>
      </section>

      <section class="panel debug-panel" id="debug-panel" aria-label="IPC Debug" style="display:none">
        <header class="panel-header"><span>RUST IPC STREAM</span></header>
        <pre id="debug-log"></pre>
      </section>

      <footer class="sixm-credit" aria-label="Developer Credit">
        <span>SIXM Framework</span>
        <span class="dot">·</span>
        <a href="https://codefather.dev" target="_blank" rel="noopener noreferrer">codefather.dev</a>
      </footer>
    </div>
  `;

  // Wire static form/button handlers once
  const chatForm = document.getElementById("chat-form");
  chatForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    const input = document.getElementById("chat-input") as HTMLInputElement | null;
    if (input && input.value.trim()) {
      sendIpc({ kind: "submit_chat", text: input.value.trim() });
      input.value = "";
    }
    input?.blur();
    sendIpc({ kind: "set_focus", has_focus: false, has_cursor: false });
  });

  document.getElementById("btn-inv")?.addEventListener("click", () => {
    state = { ...state, inventoryOpen: !state.inventoryOpen };
    patchDom();
  });

  document.getElementById("btn-dbg")?.addEventListener("click", () => {
    state = { ...state, debugOpen: !state.debugOpen };
    patchDom();
  });

  document.getElementById("btn-score")?.addEventListener("click", () => {
    state = { ...state, scoreboardOpen: !state.scoreboardOpen };
    patchDom();
  });

  const createForm = document.getElementById("create-char-form");
  createForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    const first = (document.getElementById("first-name") as HTMLInputElement | null)?.value.trim();
    const last = (document.getElementById("last-name") as HTMLInputElement | null)?.value.trim();
    if (first && last) {
      sendIpc({ kind: "request_create_character", first_name: first, last_name: last });
    }
  });

  // Esc releases focus back to GTA VI game window; Tab toggles live player scoreboard
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      (document.activeElement as HTMLElement | null)?.blur?.();
      sendIpc({ kind: "set_focus", has_focus: false, has_cursor: false });
    } else if (e.key === "Tab") {
      e.preventDefault();
      state = { ...state, scoreboardOpen: !state.scoreboardOpen };
      patchDom();
    }
  });
}

function patchDom(): void {
  if (!mounted) mountShell();

  const statusBadge = document.getElementById("nui-status-badge");
  if (statusBadge) statusBadge.textContent = state.connected ? "ONLINE" : "OFFLINE";

  const adapterPill = document.getElementById("nui-adapter-pill");
  if (adapterPill) adapterPill.textContent = state.adapterName;

  const nearbyPill = document.getElementById("nui-nearby-pill");
  if (nearbyPill) nearbyPill.textContent = `Nearby: ${state.nearbyCount} · ${state.pingMs}ms`;

  const voicePill = document.getElementById("nui-voice-pill");
  if (voicePill) {
    voicePill.textContent = state.voiceTalking
      ? `TX (${state.voiceMode})`
      : `MIC: ${state.voiceMode}`;
  }

  const kfStack = document.getElementById("killfeed-stack");
  if (kfStack) {
    kfStack.style.display = state.killFeed.length > 0 ? "" : "none";
    kfStack.innerHTML = state.killFeed
      .map(
        (k) =>
          `<div class="chat-line"><strong>${escapeHtml(k.killer_name)}</strong> ${
            k.headshot ? "⌖" : "☠"
          } <strong>${escapeHtml(k.victim_name)}</strong></div>`
      )
      .join("");
  }

  const npLayer = document.getElementById("nameplates-layer");
  if (npLayer) {
    npLayer.innerHTML = state.nameplates
      .map((np) => {
        const left = (np.screen_x * 100).toFixed(2);
        const top = (np.screen_y * 100).toFixed(2);
        const scale = Math.max(0.72, Math.min(1.08, 1.1 - np.distance_m * 0.008)).toFixed(2);
        const hp = Math.max(0, Math.min(100, np.health));
        const badge = np.is_bot
          ? `<span style="margin-left:5px;padding:1px 5px;border-radius:4px;font-size:10px;background:rgba(34,227,255,0.22);color:#22e3ff;border:1px solid rgba(34,227,255,0.5);">BOT</span>`
          : "";
        return `<div class="nameplate-tag" style="position:absolute;left:${left}%;top:${top}%;transform:translate(-50%,-100%) scale(${scale});background:rgba(11,14,22,0.78);border:1px solid rgba(255,255,255,0.18);border-radius:6px;padding:3px 8px;color:#f4f7ff;font:600 12px/1.2 'Segoe UI',sans-serif;white-space:nowrap;box-shadow:0 4px 12px rgba(0,0,0,0.45);">
          <div>${escapeHtml(np.display_name)}${badge} <span style="opacity:0.65;font-size:10px;">${np.distance_m.toFixed(0)}m</span></div>
          <div style="height:3px;background:rgba(255,255,255,0.16);border-radius:2px;margin-top:3px;overflow:hidden;"><div style="height:100%;width:${hp}%;background:linear-gradient(90deg,#22e3ff,#ff3bb5);"></div></div>
        </div>`;
      })
      .join("");
  }

  const sbPanel = document.getElementById("scoreboard-panel");
  if (sbPanel) {
    sbPanel.style.display = state.scoreboardOpen ? "" : "none";
    const sbCount = document.getElementById("scoreboard-count");
    if (sbCount) sbCount.textContent = String(state.scoreboard.length);
    const sbList = document.getElementById("scoreboard-list");
    if (sbList) {
      sbList.innerHTML =
        state.scoreboard.length === 0
          ? `<li class="muted">No players synced</li>`
          : state.scoreboard
              .map(
                (p) =>
                  `<li><span>${escapeHtml(p.display_name)} (${escapeHtml(p.job_id)})</span><span>${p.ping_ms}ms</span></li>`
              )
              .join("");
    }
  }

  // Mount sandboxed third-party resource iframes idempotently (<iframe sandbox="allow-scripts">)
  const frameHost = document.getElementById("resource-frames");
  if (frameHost) {
    for (const [resName, url] of Object.entries(state.resourceFrames)) {
      const existing = frameHost.querySelector<HTMLIFrameElement>(
        `iframe[data-resource="${CSS.escape(resName)}"]`
      );
      if (!existing) {
        const iframe = document.createElement("iframe");
        iframe.dataset.resource = resName;
        iframe.setAttribute("sandbox", "allow-scripts");
        iframe.src = url;
        iframe.style.cssText =
          "position:fixed;inset:0;width:100vw;height:100vh;border:0;pointer-events:none;background:transparent;";
        frameHost.appendChild(iframe);
      }
    }
  }

  const chatLines = document.getElementById("chat-lines");
  if (chatLines) {
    chatLines.innerHTML = state.chatLog
      .map(
        (m) => `
          <div class="chat-line ch-${m.channel}">
            <span class="ch-tag">[${m.channel.toUpperCase()}]</span>
            <strong>${escapeHtml(m.sender_name)}:</strong>
            <span>${escapeHtml(m.text)}</span>
          </div>`
      )
      .join("");
    chatLines.scrollTop = chatLines.scrollHeight;
  }

  const c = state.character;
  const hudBody = document.getElementById("hud-body");
  if (hudBody) {
    hudBody.innerHTML = c
      ? `
        <div class="char-name">${escapeHtml(c.first_name)} ${escapeHtml(c.last_name)}</div>
        <div class="char-job">${escapeHtml(c.job_id.toUpperCase())} · Grade ${c.job_grade}</div>
        <div class="money-row">
          <span class="cash">CASH ${formatMoney(c.cash)}</span>
          <span class="bank">BANK ${formatMoney(c.bank)}</span>
        </div>
        <div class="bars">
          <div class="bar"><div class="bar-fill hp" style="width:${Math.min(100, c.health)}%"></div></div>
          <div class="bar"><div class="bar-fill armor" style="width:${Math.min(100, c.armor)}%"></div></div>
        </div>
        <div class="coords">X ${c.transform.position.x.toFixed(1)} · Y ${c.transform.position.y.toFixed(1)} · Z ${c.transform.position.z.toFixed(1)}</div>`
      : `<div class="muted">No active character</div>`;
  }

  const charModal = document.getElementById("char-modal");
  const charList = document.getElementById("char-list");
  if (charModal && charList) {
    charModal.style.display = !c ? "" : "none";
    if (!c) {
      charList.innerHTML = state.characterList
        .map(
          (ch) => `
            <button class="char-card" data-select-char="${ch.id}">
              <strong>${escapeHtml(ch.first_name)} ${escapeHtml(ch.last_name)}</strong>
              <span>${escapeHtml(ch.job_id)} · ${formatMoney(ch.cash + ch.bank)}</span>
            </button>`
        )
        .join("");
      charList.querySelectorAll<HTMLButtonElement>("[data-select-char]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const id = btn.dataset.selectChar;
          if (id) {
            sendIpc({ kind: "request_select_character", character_id: id });
          }
        });
      });
    }
  }

  const inv = state.inventory;
  const invPanel = document.getElementById("inv-panel");
  if (invPanel) {
    const showInv = Boolean(state.inventoryOpen && inv);
    invPanel.style.display = showInv ? "" : "none";
    if (showInv && inv) {
      const totalWeight = inv.items.reduce((sum, i) => sum + i.weight_grams * i.quantity, 0);
      const invWeight = document.getElementById("inv-weight");
      if (invWeight) {
        invWeight.textContent = `${(totalWeight / 1000).toFixed(1)} / ${(inv.max_weight_grams / 1000).toFixed(1)} kg`;
      }
      const invList = document.getElementById("inv-list");
      if (invList) {
        invList.innerHTML =
          inv.items.length === 0
            ? `<li class="muted">Empty pockets</li>`
            : inv.items
                .map(
                  (it) =>
                    `<li><span>${escapeHtml(it.label)} ×${it.quantity}</span><span>${it.weight_grams * it.quantity}g</span></li>`
                )
                .join("");
      }
    }
  }

  const debugPanel = document.getElementById("debug-panel");
  if (debugPanel) {
    debugPanel.style.display = state.debugOpen ? "" : "none";
    if (state.debugOpen) {
      const dbgLog = document.getElementById("debug-log");
      if (dbgLog) dbgLog.textContent = state.ipcLog.join("\n");
    }
  }
}

function escapeHtml(text: string): string {
  return text
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function connectIpc(): void {
  const url = resolveIpcUrl();
  socket = new WebSocket(url);
  socket.onmessage = (ev) => {
    try {
      const msg = JSON.parse(String(ev.data)) as NuiEnvelope;
      if (msg.kind === "resource_ui") {
        const target = document.querySelector<HTMLIFrameElement>(
          `iframe[data-resource="${CSS.escape(msg.resource)}"]`
        );
        target?.contentWindow?.postMessage({ action: msg.action, data: msg.data }, "*");
      }
      state = reduceNuiState(state, msg);
      patchDom();
    } catch {
      // Ignore malformed IPC frames
    }
  };
  socket.onclose = () => {
    state = { ...state, connected: false };
    patchDom();
    window.setTimeout(connectIpc, 1500);
  };
}

mountShell();
patchDom();
connectIpc();
