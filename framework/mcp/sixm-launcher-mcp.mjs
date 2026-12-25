#!/usr/bin/env node
/**
 * SIXM Client Launcher Stdio MCP Server (JSON-RPC 2.0)
 *
 * Exposes programmatic MCP tools for every button & view in the SIXM Client Launcher UI
 * (backed by `sixm-launcher` HTTP Control API at `SIXM_LAUNCHER_URL`, default `http://127.0.0.1:7795`).
 *
 * Strictly CON-7 compliant: zero server admin mutation tools; player-safe client launcher actions only.
 */

import readline from 'node:readline';

const BASE = (process.env.SIXM_LAUNCHER_URL || 'http://127.0.0.1:7795').replace(/\/$/, '');

const TOOLS = [
  {
    name: 'launcher_get_state',
    description: 'Read live SIXM Client Launcher UI state (active tab, server list, runner/ASI status, settings, action history).',
    inputSchema: { type: 'object', properties: {}, required: [] },
  },
  {
    name: 'launcher_list_buttons',
    description: 'List every clickable button/control in the SIXM Client Launcher UI with its exact action_id and params schema.',
    inputSchema: { type: 'object', properties: {}, required: [] },
  },
  {
    name: 'launcher_click_button',
    description: 'Click/invoke any button in the SIXM Client Launcher UI by its action_id, updating the live UI over WebSocket.',
    inputSchema: {
      type: 'object',
      properties: {
        action_id: { type: 'string', description: 'Button action_id from launcher_list_buttons (e.g. nav.servers, hero.play, server.connect)' },
        params: { type: 'object', description: 'Optional parameters for the button action' },
      },
      required: ['action_id'],
    },
  },
  {
    name: 'launcher_navigate',
    description: 'Switch the active SIXM Client Launcher UI tab (home, servers, freeroam, mods, settings, profile).',
    inputSchema: {
      type: 'object',
      properties: {
        tab: { type: 'string', enum: ['home', 'servers', 'freeroam', 'mods', 'settings', 'profile'] },
      },
      required: ['tab'],
    },
  },
  {
    name: 'launcher_connect_server',
    description: 'Select a server in the Server Browser and update the quick-connect URL.',
    inputSchema: {
      type: 'object',
      properties: {
        server_id: { type: 'string', description: 'Server id (e.g. vice-life-dev, leonida-state-rp, sixm-sandbox-bots, vice-beach-drift)' },
      },
      required: ['server_id'],
    },
  },
  {
    name: 'launcher_stage_and_launch',
    description: 'Stage sixm_adapter_vodka.asi and build/verify the VODKA launch plan (dry_run defaults to true).',
    inputSchema: {
      type: 'object',
      properties: {
        dry_run: { type: 'boolean', description: 'If true (default), verify launch plan without spawning vodka.exe' },
      },
    },
  },
  {
    name: 'launcher_verify_all_buttons',
    description: 'Automated self-test that clicks through all 6 tabs and player-safe launcher buttons in sequence and returns a pass/fail report.',
    inputSchema: { type: 'object', properties: {}, required: [] },
  },
];

async function apiGet(path) {
  const res = await fetch(`${BASE}${path}`);
  return { status: res.status, data: await res.json() };
}

async function apiPost(path, body) {
  const res = await fetch(`${BASE}${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  return { status: res.status, data: await res.json() };
}

async function callTool(name, args = {}) {
  switch (name) {
    case 'launcher_get_state':
      return (await apiGet('/api/launcher/state')).data;
    case 'launcher_list_buttons':
      return (await apiGet('/api/launcher/actions')).data;
    case 'launcher_click_button':
      return (await apiPost('/api/launcher/action', {
        action_id: args.action_id,
        params: args.params || {},
      })).data;
    case 'launcher_navigate':
      return (await apiPost('/api/launcher/action', {
        action_id: `nav.${args.tab}`,
        params: {},
      })).data;
    case 'launcher_connect_server':
      return (await apiPost('/api/launcher/action', {
        action_id: 'server.connect',
        params: { server_id: args.server_id },
      })).data;
    case 'launcher_stage_and_launch': {
      const stage = await apiPost('/api/launcher/action', { action_id: 'mods.restage_asi', params: {} });
      const play = await apiPost('/api/launcher/action', {
        action_id: 'hero.play',
        params: { dry_run: args.dry_run !== false },
      });
      return { stage: stage.data, play: play.data };
    }
    case 'launcher_verify_all_buttons': {
      const sequence = [
        ['nav.home', {}],
        ['nav.freeroam', {}],
        ['freeroam.set_mode', { mode: 'multiplayer_freeroam' }],
        ['nav.mods', {}],
        ['mods.clear_cache', {}],
        ['nav.settings', {}],
        ['settings.save', { runner_variant: 'vodka', driver_mode: 'auto', direct_launch_autostart: true }],
        ['nav.profile', {}],
        ['nav.servers', {}],
        ['server.refresh', {}],
        ['server.connect', { server_id: 'vice-life-dev' }],
        ['hero.copy_url', {}],
        ['hero.play', { dry_run: true }],
      ];
      const results = [];
      let passed = 0;
      for (const [action_id, params] of sequence) {
        const r = await apiPost('/api/launcher/action', { action_id, params });
        const ok = Boolean(r.data && r.data.ok);
        if (ok) passed++;
        results.push({ action_id, ok, message: r.data?.message || '' });
      }
      // Also verify CON-7 client proxy blocks /api/admin/*
      const con7 = await apiGet('/api/launcher/proxy/api/admin/catalog');
      const con7Blocked = con7.status === 403;
      return {
        total_buttons_tested: sequence.length,
        passed,
        failed: sequence.length - passed,
        con7_admin_proxy_blocked: con7Blocked,
        results,
      };
    }
    default:
      throw new Error(`Unknown tool: ${name}`);
  }
}

function send(obj) {
  process.stdout.write(JSON.stringify(obj) + '\n');
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async line => {
  if (!line.trim()) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params } = req;
  try {
    if (method === 'initialize') {
      send({
        jsonrpc: '2.0',
        id,
        result: {
          protocolVersion: '2024-11-05',
          capabilities: { tools: {} },
          serverInfo: { name: 'sixm-launcher-mcp', version: '0.1.0' },
        },
      });
    } else if (method === 'notifications/initialized') {
      // no response required
    } else if (method === 'tools/list') {
      send({ jsonrpc: '2.0', id, result: { tools: TOOLS } });
    } else if (method === 'tools/call') {
      const result = await callTool(params.name, params.arguments || {});
      send({
        jsonrpc: '2.0',
        id,
        result: {
          content: [{ type: 'text', text: JSON.stringify(result, null, 2) }],
        },
      });
    } else if (id !== undefined) {
      send({ jsonrpc: '2.0', id, error: { code: -32601, message: `Method not found: ${method}` } });
    }
  } catch (err) {
    if (id !== undefined) {
      send({ jsonrpc: '2.0', id, error: { code: -32000, message: String(err.message || err) } });
    }
  }
});
