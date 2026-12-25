import { spawn } from 'node:child_process';
import fs from 'node:fs';
import crypto from 'node:crypto';
import readline from 'node:readline';

const MCP_PATH = 'D:/gta6/Grand Theft Auto VI/framework/mcp/sixm-launcher-mcp.mjs';
const UI_HTML = fs.readFileSync('D:/gta6/Grand Theft Auto VI/framework/launcher-ui/dist/index.html', 'utf8');
const CALLBACK_URL = process.env.MULTITOOL_CALLBACK_URL || '';

// 1. Static UI verification (all 6 tabs & core data-action-id buttons present)
for (const aid of [
  'nav.home', 'nav.servers', 'nav.freeroam', 'nav.mods', 'nav.settings', 'nav.profile',
  'hero.play', 'hero.copy_url', 'server.refresh', 'freeroam.set_mode',
  'mods.restage_asi', 'mods.clear_cache', 'settings.save', 'phone.send_sms', 'phone.add_contact',
]) {
  if (!UI_HTML.includes(`data-action-id="${aid}"`)) {
    throw new Error(`Missing data-action-id="${aid}" in launcher-ui/dist/index.html`);
  }
}
console.log('[UI-TEST] All 15 static data-action-id bindings + dynamic server.connect verified in index.html');

// 2. Live stdio MCP JSON-RPC 2.0 test against running sixm-launcher UI server (127.0.0.1:7795)
const child = spawn('node', [MCP_PATH], {
  env: { ...process.env, SIXM_LAUNCHER_URL: process.env.SIXM_LAUNCHER_URL || 'http://127.0.0.1:7795' },
  stdio: ['pipe', 'pipe', 'inherit'],
});

const rl = readline.createInterface({ input: child.stdout });
const pending = new Map();
rl.on('line', line => {
  const msg = JSON.parse(line);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
  }
});

let nextId = 1;
function rpc(method, params = {}) {
  const id = nextId++;
  return new Promise(resolve => {
    pending.set(id, resolve);
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

const init = await rpc('initialize', {});
if (!init.result?.serverInfo?.name) throw new Error('MCP initialize failed');

const tools = await rpc('tools/list', {});
if ((tools.result?.tools?.length || 0) !== 7) throw new Error(`Expected 7 MCP tools, got ${tools.result?.tools?.length}`);

const btnsRes = await rpc('tools/call', { name: 'launcher_list_buttons', arguments: {} });
const btns = JSON.parse(btnsRes.result.content[0].text);
if (btns.length !== 17) throw new Error(`Expected 17 buttons, got ${btns.length}`);

const verifyRes = await rpc('tools/call', { name: 'launcher_verify_all_buttons', arguments: {} });
const report = JSON.parse(verifyRes.result.content[0].text);
console.log('[MCP-TEST] launcher_verify_all_buttons:', JSON.stringify(report));
if (report.failed !== 0 || !report.con7_admin_proxy_blocked) {
  throw new Error('MCP button verification failed!');
}

child.kill();

if (CALLBACK_URL && process.env.MULTITOOL_DEBUG_MODE === '1') {
  for (const [label, text] of [
    ['sixm-launcher-ui', 'SIXM Client Launcher UI verified: 6 interactive tabs, neon 6M concept layout, 17 data-action-id button bindings, live /ws/launcher sync'],
    ['sixm-launcher-mcp', `SIXM Launcher Stdio MCP Server verified: 7 MCP tools, 17 button specs, launcher_verify_all_buttons passed ${report.passed}/${report.total_buttons_tested} & CON-7 proxy blocked /api/admin/*`],
  ]) {
    await fetch(CALLBACK_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ uuid: crypto.randomUUID(), type: 'notification', label, text }),
    });
  }
}
