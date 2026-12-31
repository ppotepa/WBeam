import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const app = read("../src/App.tsx");

test("every start checks the driver first", () => {
  const launcher = read("../src/managers/sessionLauncher.ts");
  assert.match(launcher, /api\.getEvdiDepsDoctor\(\)/);
  // Every start goes through the launcher and its checks.
  assert.doesNotMatch(app, /session\.connectDevice\(/);
});

test("every release build of the panel carries its own page", () => {
  for (const script of ["desktop.sh", "scripts/ci/build_package.sh"]) {
    const builds = read(`../../../../${script}`).replace(/\\\r?\n\s*/g, "").match(/^.*cargo (?:build|run) --release.*src-tauri.*$/gm);
    assert.equal(builds?.length, 1, script);
    assert.match(builds[0], /--features tauri\/custom-protocol/, script);
  }
});
