#!/usr/bin/env node
/**
 * SIXM Live Compatibility Stress Probe Runner
 *
 * Probes 24 diverse vehicles (2 per class across all 12 GTA VI classes) with tuning mods,
 * 24 diverse weapons with slot-grouped attachments, 24 male_mr1 apparel/jewelry/watch items,
 * and business/property/vehicle ownership against a running `sixm-server` + live GTA VI (`vodka.exe`).
 *
 * Usage:
 *   node framework/scripts/probe_compat_matrix.mjs [--base http://127.0.0.1:7777] [--delay-ms 400]
 */

import crypto from 'node:crypto';
import { execSync } from 'node:child_process';

const args = process.argv.slice(2);
const baseIdx = args.indexOf('--base');
const BASE = baseIdx >= 0 ? args[baseIdx + 1] : 'http://127.0.0.1:7777';
const delayIdx = args.indexOf('--delay-ms');
const DELAY_MS = delayIdx >= 0 ? Number(args[delayIdx + 1]) : 400;
const CALLBACK_URL = process.env.MULTITOOL_CALLBACK_URL || '';

const sleep = ms => new Promise(r => setTimeout(r, ms));

function isVodkaAlive() {
  try {
    const out = execSync('powershell -NoProfile -Command "(Get-Process vodka -ErrorAction SilentlyContinue).Id"', { encoding: 'utf8' }).trim();
    return out.length > 0;
  } catch {
    return false;
  }
}

async function getJson(path) {
  const res = await fetch(`${BASE}${path}`);
  return { status: res.status, data: await res.json() };
}

async function postJson(path, body) {
  const res = await fetch(`${BASE}${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  return { status: res.status, data: await res.json() };
}

async function main() {
  const status = await getJson('/api/status');
  if (status.status !== 200) throw new Error(`Server unreachable at ${BASE}`);
  console.log(`[probe] Connected to ${status.data.server_name} (sessions=${status.data.connected_sessions}, vodka_alive=${isVodkaAlive()})`);

  // 0. Live CON-4 Mission Suppression, Script Thread List & Mobile Phone State
  const supRes = await postJson('/api/admin/missions/suppress', {
    suppressed: true,
    hide_mission_hud: true,
    suppress_temperament: true,
  });
  const scrRes = await postJson('/api/admin/scripts/list', {});
  const phRead = await postJson('/api/admin/phone/state', { read_only: true });
  const phContact = await postJson('/api/phone/contacts', {
    player: 'local_player',
    name: 'Lucia',
    number: '305-555-0199',
  });
  const phSms = await postJson('/api/phone/sms', {
    player: 'local_player',
    from: 'Lucia',
    text: 'Live GTA VI stress probe started!',
  });
  console.log(`[probe] Pre-flight: missions_suppress=${supRes.status}, scripts_list=${scrRes.status}, phone_read=${phRead.status}, contact=${phContact.status}, sms=${phSms.status}`);
  await sleep(300);

  // 1. Select 24 diverse vehicles (up to 2 per class)
  const vehRes = await getJson('/api/catalog/vehicles?limit=500');
  const byClass = new Map();
  for (const v of vehRes.data.vehicles || []) {
    const cls = v.class || 'Uncategorized';
    if (!byClass.has(cls)) byClass.set(cls, []);
    if (byClass.get(cls).length < 2) byClass.get(cls).push(v);
  }
  const sampleVehicles = [...byClass.values()].flat().slice(0, 24);
  console.log(`[probe] Probing ${sampleVehicles.length} vehicles across ${byClass.size} classes...`);

  let vehOk = 0;
  let vehFail = 0;
  for (const v of sampleVehicles) {
    if (!isVodkaAlive()) {
      console.error(`[probe] ABORT: vodka.exe exited before vehicle ${v.model}! Check sixm_probe_breadcrumb.jsonl`);
      process.exit(2);
    }
    const mods = (v.allowed_mod_hashes || []).slice(0, 2);
    const probeId = `veh-${v.model}-${Date.now()}`;
    const r = await postJson('/api/admin/spawn-vehicle', {
      model: v.model,
      mod_kit: 0,
      mod_hashes: mods,
      livery: 0,
      delete_previous: true,
      probe_id: probeId,
    });
    const ok = r.status === 200 && r.data.ok;
    if (ok) vehOk++; else vehFail++;
    await postJson('/api/admin/probe/record', {
      domain: 'vehicle',
      target_key: v.model,
      ok,
      verified_mods: ok ? mods : [],
      rejected_mods: ok ? [] : mods,
      crash_risk_mods: [],
      note: ok ? 'live_probe_dispatched_no_crash' : `status_${r.status}`,
    });
    await sleep(DELAY_MS);
  }
  await postJson('/api/admin/delete-vehicle', {});

  // 2. Select 24 diverse weapons with attachments
  const wpnRes = await getJson('/api/catalog/weapons?limit=200');
  const sampleWeapons = (wpnRes.data.weapons || [])
    .filter(w => (w.allowed_mod_hashes || []).length > 0)
    .slice(0, 24);
  console.log(`[probe] Probing ${sampleWeapons.length} weapons with attachments...`);

  let wpnOk = 0;
  let wpnFail = 0;
  for (const w of sampleWeapons) {
    if (!isVodkaAlive()) {
      console.error(`[probe] ABORT: vodka.exe exited before weapon ${w.name}! Check sixm_probe_breadcrumb.jsonl`);
      process.exit(3);
    }
    const atts = (w.allowed_mod_hashes || []).slice(0, 3);
    const r = await postJson('/api/admin/give-weapon', {
      weapon: w.name,
      ammo: 120,
      attachment_hashes: atts,
      equip_now: true,
      probe_id: `wpn-${w.name}-${Date.now()}`,
    });
    const ok = r.status === 200 && r.data.ok;
    if (ok) wpnOk++; else wpnFail++;
    await postJson('/api/admin/probe/record', {
      domain: 'weapon',
      target_key: w.name,
      ok,
      verified_mods: ok ? atts : [],
      rejected_mods: ok ? [] : atts,
      crash_risk_mods: [],
      note: ok ? 'live_probe_dispatched_no_crash' : `status_${r.status}`,
    });
    await sleep(DELAY_MS);
  }

  // 3. Select 24 male_mr1 apparel, watches & jewelry items
  const slots = ['jewelry', 'watches', 'eyewear', 'headwear', 'tops', 'bottoms', 'footwear'];
  const sampleApparel = [];
  for (const slot of slots) {
    const aRes = await getJson(`/api/catalog/apparel?slot=${slot}&body_type=male_mr1&limit=4`);
    for (const g of aRes.data.garments || []) {
      if (sampleApparel.length < 24) sampleApparel.push(g);
    }
  }
  console.log(`[probe] Probing ${sampleApparel.length} male_mr1 apparel/jewelry/watch items...`);
  let apparelOk = 0;
  for (const g of sampleApparel) {
    if (!isVodkaAlive()) {
      console.error(`[probe] ABORT: vodka.exe exited before apparel ${g.name}! Check sixm_probe_breadcrumb.jsonl`);
      process.exit(4);
    }
    const r = await postJson('/api/admin/equip-apparel', {
      item_hashes: [g.hash],
      body_type: 'male_mr1',
      probe_id: `apparel-${g.name}-${Date.now()}`,
    });
    if (r.status === 200 && r.data.ok) apparelOk++;
    await sleep(Math.min(DELAY_MS, 250));
  }

  // 4. Business, property & vehicle ownership check
  const biz = await postJson('/api/admin/assign-business', { player: 'jason', id: '0x0179139d' });
  const prop = await postJson('/api/admin/assign-property', { player: 'jason', id: 'property_apartment_bayside' });
  const ownVeh = await postJson('/api/admin/assign-vehicle', { player: 'jason', model: 'italirsx', mod_hashes: ['0x83dc4aa8'] });
  const assets = await getJson('/api/player/assets?player=jason');

  // 5. Unknown event discovery check
  const rawEv = await getJson('/api/events?kind=raw_game_event&limit=20');

  const summary = `SIXM Live Matrix Probe complete (vodka_alive=${isVodkaAlive()}): vehicles=${vehOk}/${sampleVehicles.length} (fail=${vehFail}), weapons=${wpnOk}/${sampleWeapons.length} (fail=${wpnFail}), apparel/jewelry=${apparelOk}/${sampleApparel.length}, ownership=(biz=${biz.status}, prop=${prop.status}, veh=${ownVeh.status}, total_assets=${(assets.data.businesses?.length||0)+(assets.data.properties?.length||0)+(assets.data.vehicles?.length||0)}), unknown_events_captured=${rawEv.data.recent?.length||0}`;
  console.log(summary);

  if (CALLBACK_URL && process.env.MULTITOOL_DEBUG_MODE === '1') {
    await fetch(CALLBACK_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        uuid: crypto.randomUUID(),
        type: 'notification',
        label: 'sixm-compat-live-probe',
        text: summary,
      }),
    });
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});
