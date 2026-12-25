let currentState = null;

async function invokeAction(action_id, params = {}) {
  const res = await fetch('/api/launcher/action', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ action_id, params }),
  });
  const json = await res.json();
  if (json.state) renderState(json.state);
  if (action_id === 'phone.send_sms' || action_id === 'phone.add_contact' || action_id === 'nav.profile') {
    refreshProfileAndPhone();
  }
  return json;
}

function renderState(st) {
  currentState = st;

  // 1. Active tab
  document.querySelectorAll('.nav-item').forEach(btn => {
    btn.classList.toggle('active', btn.dataset.tab === st.active_tab);
  });
  document.querySelectorAll('.tab-panel').forEach(panel => {
    panel.classList.toggle('active', panel.id === `panel-${st.active_tab}`);
  });

  // 2. Quick-connect URL
  const urlInput = document.getElementById('quick-connect-input');
  if (urlInput && document.activeElement !== urlInput) {
    urlInput.value = st.quick_connect_url || 'ws://127.0.0.1:7777';
  }

  // 3. Server Browser Table
  const search = (document.getElementById('server-search')?.value || '').toLowerCase();
  const tbody = document.getElementById('server-tbody');
  if (tbody) {
    tbody.innerHTML = '';
    for (const srv of st.servers || []) {
      if (search && !srv.name.toLowerCase().includes(search) && !srv.tags.join(' ').toLowerCase().includes(search)) {
        continue;
      }
      const tr = document.createElement('tr');
      if (srv.id === st.selected_server_id) tr.classList.add('selected');
      tr.innerHTML = `
        <td><strong>${srv.name}</strong></td>
        <td>${srv.tags.map(t => `<span class="tag-pill">${t}</span>`).join('')}</td>
        <td>${srv.players} / ${srv.max_players}</td>
        <td>${srv.ping_ms} ms</td>
        <td style="text-align:right">
          <button class="btn-connect" data-action-id="server.connect" data-server-id="${srv.id}">Connect</button>
        </td>
      `;
      tbody.appendChild(tr);
    }
  }

  // 4. Home & Statusbar
  const sel = (st.servers || []).find(s => s.id === st.selected_server_id);
  const el = id => document.getElementById(id);
  if (el('home-server-name')) el('home-server-name').textContent = sel ? sel.name : 'Vice Life RP [DEV]';
  if (el('home-server-url')) el('home-server-url').textContent = st.quick_connect_url;
  if (el('home-natives-count')) el('home-natives-count').textContent = String(st.verified_natives_count || 97);
  if (el('profile-username')) el('profile-username').textContent = st.profile_username || 'codefather-labs';
  if (el('status-runner')) el('status-runner').textContent = `Runner: ${st.runner_status}`;
  if (el('status-adapter')) el('status-adapter').textContent = `Adapter: ${st.adapter_status}`;
  if (el('status-launch')) {
    el('status-launch').textContent = `Direct Launch: ${st.settings?.direct_launch_autostart ? 'Auto-Start' : 'Manual'}`;
  }
  if (el('status-toast')) el('status-toast').textContent = st.last_toast || '';
  if (el('mods-adapter-status')) el('mods-adapter-status').textContent = st.adapter_status;
  if (el('mods-sha256')) el('mods-sha256').textContent = st.adapter_sha256 || 'Not built';

  // 5. Freeroam mode cards
  el('mode-mp')?.classList.toggle('active', st.settings?.freeroam_mode === 'multiplayer_freeroam');
  el('mode-sandbox')?.classList.toggle('active', st.settings?.freeroam_mode === 'local_sandbox');

  // 6. Settings inputs
  if (el('set-runner')) el('set-runner').value = st.settings?.runner_variant || 'vodka';
  if (el('set-driver')) el('set-driver').value = st.settings?.driver_mode || 'auto';
  if (el('set-autostart')) el('set-autostart').checked = Boolean(st.settings?.direct_launch_autostart);

  // 7. Action log
  const logList = el('action-history-list');
  if (logList) {
    const items = [...(st.action_history || [])].reverse().slice(0, 12);
    logList.innerHTML = items.length
      ? items.map(e => `<div class="log-row"><span><strong>${e.action_id}</strong> — ${e.message}</span><span>${e.ok ? 'OK' : 'ERR'}</span></div>`).join('')
      : '<div class="log-row"><span>No actions recorded yet. Click any button or invoke via MCP.</span></div>';
  }
}

async function refreshProfileAndPhone() {
  try {
    const [assetsRes, smsRes] = await Promise.all([
      fetch('/api/launcher/proxy/api/player/assets?player=local_player'),
      fetch('/api/launcher/proxy/api/phone/sms?player=local_player'),
    ]);
    if (assetsRes.ok) {
      const a = await assetsRes.json();
      const el = document.getElementById('profile-assets-summary');
      if (el) {
        el.textContent = `${a.businesses?.length || 0} Businesses · ${a.properties?.length || 0} Properties · ${a.vehicles?.length || 0} Vehicles`;
      }
    }
    if (smsRes.ok) {
      const s = await smsRes.json();
      const box = document.getElementById('phone-sms-list');
      if (box) {
        const msgs = [...(s.messages || [])].reverse().slice(0, 8);
        box.innerHTML = msgs.length
          ? msgs.map(m => `<div class="log-row"><span><strong>${m.from}:</strong> ${m.text}</span></div>`).join('')
          : '<div class="log-row"><span>Inbox empty.</span></div>';
      }
    }
  } catch {
    // Offline server is fine in pure client mode
  }
}

// Unified click handler for ALL data-action-id buttons
document.addEventListener('click', async e => {
  const btn = e.target.closest('[data-action-id]');
  if (!btn) return;
  const actionId = btn.dataset.actionId;
  if (actionId === 'server.connect') {
    await invokeAction('server.connect', { server_id: btn.dataset.serverId || 'vice-life-dev' });
  } else if (actionId === 'freeroam.set_mode') {
    await invokeAction('freeroam.set_mode', { mode: btn.dataset.mode || 'multiplayer_freeroam' });
  } else if (actionId === 'settings.save') {
    await invokeAction('settings.save', {
      runner_variant: document.getElementById('set-runner')?.value || 'vodka',
      driver_mode: document.getElementById('set-driver')?.value || 'auto',
      direct_launch_autostart: Boolean(document.getElementById('set-autostart')?.checked),
    });
  } else if (actionId === 'phone.send_sms') {
    await invokeAction('phone.send_sms', {
      from: 'codefather-labs',
      text: document.getElementById('phone-sms-text')?.value || 'Hello from 6M Launcher!',
    });
  } else if (actionId === 'phone.add_contact') {
    await invokeAction('phone.add_contact', { name: 'Lucia', number: '305-555-0199' });
  } else if (actionId === 'hero.play') {
    await invokeAction('hero.play', { dry_run: false });
  } else {
    await invokeAction(actionId, {});
  }
});

document.getElementById('server-search')?.addEventListener('input', () => {
  if (currentState) renderState(currentState);
});

document.getElementById('quick-connect-input')?.addEventListener('change', e => {
  invokeAction('hero.set_url', { url: e.target.value });
});

// Native frameless desktop window controls (sixm-desktop.exe via wry window.ipc)
function postWinIpc(cmd) {
  try {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(cmd);
    }
  } catch {}
}
document.getElementById('custom-titlebar')?.addEventListener('mousedown', e => {
  if (!e.target.closest('.win-btn') && e.button === 0) {
    postWinIpc('win:drag');
  }
});
document.getElementById('custom-titlebar')?.addEventListener('dblclick', e => {
  if (!e.target.closest('.win-btn')) postWinIpc('win:maximize');
});
document.getElementById('win-min')?.addEventListener('click', () => postWinIpc('win:minimize'));
document.getElementById('win-max')?.addEventListener('click', () => postWinIpc('win:maximize'));
document.getElementById('win-close')?.addEventListener('click', () => postWinIpc('win:close'));

// Live WebSocket sync so MCP button clicks update the rendered UI instantaneously!
function connectWs() {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(`${proto}//${location.host}/ws/launcher`);
  ws.onmessage = ev => {
    try {
      renderState(JSON.parse(ev.data));
    } catch {}
  };
  ws.onclose = () => setTimeout(connectWs, 1500);
}

fetch('/api/launcher/state')
  .then(r => r.json())
  .then(st => {
    renderState(st);
    refreshProfileAndPhone();
    connectWs();
  });
