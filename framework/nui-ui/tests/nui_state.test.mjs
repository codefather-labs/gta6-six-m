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
