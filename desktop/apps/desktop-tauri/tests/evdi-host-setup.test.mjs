import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const native = readFileSync(new URL("../src-tauri/src/virtual_monitor.rs", import.meta.url), "utf8");
const main = readFileSync(new URL("../src-tauri/src/main.rs", import.meta.url), "utf8");
const client = readFileSync(new URL("../src/managers/hostApiManager.ts", import.meta.url), "utf8");

test("driver setup is reachable and blocked while streams run", () => {
  const app = read("../src/App.tsx");
  const settings = read("../src/components/SettingsDialog.tsx");
  assert.match(app, /aria-label=\{t\("app\.settings"\)\}/);
  assert.match(app, /streamsActive=\{streamsActive\(\)\}/);
  assert.match(settings, /disabled=\{props\.setup\.installing\(\) \|\| !doctor\(\)\?\.actionable \|\| props\.streamsActive\}/);
});

test("the driver check of the panel is the EVDI one", () => {
  assert.match(main, /evdi_deps_check,/);
  assert.match(native, /async fn evdi_deps_check\(/);
  assert.match(native, /virtual-deps-check\.sh/);
  assert.match(native, /"--backend", "evdi"/);
  assert.match(client, /invoke<VirtualDoctor>\("evdi_deps_check"\)/);
});

test("EVDI dependency check does not require Xvfb or xrandr", () => {
  const check = readFileSync(new URL("../../../../scripts/virtual-deps-check.sh", import.meta.url), "utf8");
  const evdi = check.slice(check.indexOf('if [[ "$BACKEND" == "evdi" ]]'), check.indexOf("else\n  # Portal is a user-session service"));
  assert.match(evdi, /modinfo evdi/);
  assert.doesNotMatch(evdi, /command_exists (Xvfb|xrandr)/);
  assert.match(check, /--backend/);
});

test("native EVDI doctor limits the subprocess independently of JS timeout", () => {
  assert.match(native, /command_output_timeout\(/);
  assert.match(native, /std::time::Duration::from_secs\(4\)/);
  // Missing prerequisites are reported by JSON even if the shell diagnostic
  // itself returns a nonzero exit status.
  assert.match(native, /let ok = response\.get\("ok"\)/);
  assert.match(native, /&& output\.status\.success\(\)/);
});
