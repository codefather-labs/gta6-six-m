import "./styles.css";
import type { NuiEnvelope } from "./protocol";
import { formatMoney, initialNuiState, reduceNuiState, type NuiViewState } from "./state";

let state: NuiViewState = initialNuiState();
let socket: WebSocket | null = null;

function resolveIpcUrl(): string {
  const params = new URLSearchParams(window.location.search);
  return params.get("ipc") ?? "ws://127.0.0.1:7780/nui";
}

function sendIpc(env: NuiEnvelope): void {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(env));
  }
}

function render(): void {
  const root = document.getElementById("nui-root");
  if (!root) return;

  const c = state.character;
  const inv = state.inventory;
  const totalWeight = inv
    ? inv.items.reduce((sum, i) => sum + i.weight_grams * i.quantity, 0)
    : 0;

  root.innerHTML = `
    <div class="nui-layer">
      <section class="panel chat-panel" aria-label="RP Chat">
        <header class="panel-header">
          <span>LEONIDA RP CHAT</span>
          <span class="badge">${state.connected ? "ONLINE" : "OFFLINE"}</span>
        </header>
        <div class="chat-lines" id="chat-lines">
          ${state.chatLog
            .map(
              (m) => `
            <div class="chat-line ch-${m.channel}">
              <span class="ch-tag">[${m.channel.toUpperCase()}]</span>
              <strong>${escapeHtml(m.sender_name)}:</strong>
              <span>${escapeHtml(m.text)}</span>
            </div>`
            )
            .join("")}
        </div>
        <form id="chat-form" class="chat-form">
          <input id="chat-input" type="text" placeholder="Message or /me /do /ooc /pay ..." autocomplete="off" />
          <button type="submit">Send</button>
        </form>
      </section>

      <section class="panel hud-panel" aria-label="Player HUD">
        <div class="hud-top">
          <span class="adapter-pill">${escapeHtml(state.adapterName)}</span>
          <span class="nearby-pill">Nearby: ${state.nearbyCount}</span>
        </div>
        ${
          c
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
          <div class="coords">X ${c.transform.position.x.toFixed(1)} · Y ${c.transform.position.y.toFixed(1)} · Z ${c.transform.position.z.toFixed(1)}</div>
        `
            : `<div class="muted">No active character</div>`
        }
        <div class="hud-actions">
          <button id="btn-inv" type="button">Inventory (I)</button>
          <button id="btn-dbg" type="button">IPC Debug</button>
        </div>
      </section>

      ${
        !c && state.characterList.length >= 0
          ? `
        <section class="panel char-modal" aria-label="Character Selection">
          <header class="panel-header"><span>CHARACTER SELECT</span></header>
          <div class="char-list">
            ${state.characterList
              .map(
                (ch) => `
              <button class="char-card" data-select-char="${ch.id}">
                <strong>${escapeHtml(ch.first_name)} ${escapeHtml(ch.last_name)}</strong>
                <span>${escapeHtml(ch.job_id)} · ${formatMoney(ch.cash + ch.bank)}</span>
              </button>`
              )
              .join("")}
          </div>
          <form id="create-char-form" class="create-char-form">
            <input id="first-name" placeholder="First Name" required />
            <input id="last-name" placeholder="Last Name" required />
            <button type="submit">Create Character</button>
          </form>
        </section>`
          : ""
      }

      ${
        state.inventoryOpen && inv
          ? `
        <section class="panel inv-panel" aria-label="Inventory">
          <header class="panel-header">
            <span>INVENTORY</span>
            <span>${(totalWeight / 1000).toFixed(1)} / ${(inv.max_weight_grams / 1000).toFixed(1)} kg</span>
          </header>
          <ul class="inv-list">
            ${
              inv.items.length === 0
                ? `<li class="muted">Empty pockets</li>`
                : inv.items
                    .map(
                      (it) =>
                        `<li><span>${escapeHtml(it.label)} ×${it.quantity}</span><span>${it.weight_grams * it.quantity}g</span></li>`
                    )
                    .join("")
            }
          </ul>
        </section>`
          : ""
      }

      ${
        state.debugOpen
          ? `
        <section class="panel debug-panel" aria-label="IPC Debug">
          <header class="panel-header"><span>RUST IPC STREAM</span></header>
          <pre>${state.ipcLog.map(escapeHtml).join("\n")}</pre>
        </section>`
          : ""
      }

      <footer class="sixm-credit" aria-label="Developer Credit">
        <span>SIXM Framework</span>
        <span class="dot">·</span>
        <a href="https://codefather.dev" target="_blank" rel="noopener noreferrer">codefather.dev</a>
      </footer>
    </div>
  `;

  wireDomEvents();
}

function wireDomEvents(): void {
  const chatForm = document.getElementById("chat-form");
  chatForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    const input = document.getElementById("chat-input") as HTMLInputElement | null;
    if (input && input.value.trim()) {
      sendIpc({ kind: "submit_chat", text: input.value.trim() });
      input.value = "";
    }
  });

  document.getElementById("btn-inv")?.addEventListener("click", () => {
    state = { ...state, inventoryOpen: !state.inventoryOpen };
    render();
  });

  document.getElementById("btn-dbg")?.addEventListener("click", () => {
    state = { ...state, debugOpen: !state.debugOpen };
    render();
  });

  document.querySelectorAll<HTMLButtonElement>("[data-select-char]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.selectChar;
      if (id) {
        sendIpc({ kind: "request_select_character", character_id: id });
      }
    });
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
      render();
    } catch {
      // Ignore malformed IPC frames
    }
  };
  socket.onclose = () => {
    state = { ...state, connected: false };
    render();
    window.setTimeout(connectIpc, 1500);
  };
}

render();
connectIpc();
