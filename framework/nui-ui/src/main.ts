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
        </div>
        <div id="hud-body"></div>
        <div class="hud-actions">
          <button id="btn-inv" type="button">Inventory (I)</button>
          <button id="btn-dbg" type="button">IPC Debug</button>
        </div>
      </section>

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

  const createForm = document.getElementById("create-char-form");
  createForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    const first = (document.getElementById("first-name") as HTMLInputElement | null)?.value.trim();
    const last = (document.getElementById("last-name") as HTMLInputElement | null)?.value.trim();
    if (first && last) {
      sendIpc({ kind: "request_create_character", first_name: first, last_name: last });
    }
  });

  // Esc releases focus back to GTA VI game window
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      (document.activeElement as HTMLElement | null)?.blur?.();
      sendIpc({ kind: "set_focus", has_focus: false, has_cursor: false });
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
