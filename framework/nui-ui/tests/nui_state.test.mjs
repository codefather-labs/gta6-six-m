import assert from "node:assert/strict";
import test from "node:test";
import fs from "node:fs";
import path from "node:path";

test("NUI overlay bundle stays strictly presentation-only (no Node runtime imports in src)", () => {
  const srcDir = path.resolve(import.meta.dirname, "..", "src");
  const files = fs.readdirSync(srcDir).filter((f) => f.endsWith(".ts"));
  assert.ok(files.includes("main.ts"));
  assert.ok(files.includes("state.ts"));
  assert.ok(files.includes("protocol.ts"));
  for (const f of files) {
    const content = fs.readFileSync(path.join(srcDir, f), "utf8");
    assert.equal(content.includes("node:fs"), false, `${f} must not import node:fs`);
    assert.equal(content.includes("child_process"), false, `${f} must not import child_process`);
  }
});

test("Layer-1 Admin Trainer gate is strictly default-off and unmounted when isAdmin=false", () => {
  const mainTs = fs.readFileSync(path.resolve(import.meta.dirname, "..", "src", "main.ts"), "utf8");
  const stateTs = fs.readFileSync(path.resolve(import.meta.dirname, "..", "src", "state.ts"), "utf8");
  assert.ok(stateTs.includes("isAdmin: false"), "isAdmin must default to false");
  assert.ok(mainTs.includes("if (!state.isAdmin)"), "patchAdminTrainer must gate on state.isAdmin");
  assert.ok(mainTs.includes("save_spawn_point"), "trainer must support Save Spawn Location");
  assert.ok(mainTs.includes("Сохранить локацию для спавна"), "trainer must expose Save Spawn Location label");
});
