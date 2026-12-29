import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const app = read("../src/App.tsx");
const card = read("../src/components/DeviceCard.tsx");
const dialog = read("../src/components/OptionsDialog.tsx");
const settings = read("../src/components/SettingsDialog.tsx");
const native = readFileSync(new URL("../src-tauri/src/main.rs", import.meta.url), "utf8");

test("only supported backends are offered", () => {
  const options = [...dialog.matchAll(/<option value="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(options, ["auto", "evdi", "wayland_portal"]);
});

test("legacy capture names never reach the screen", async () => {
  const { safeUiText, captureLabel, isSupportedCaptureMode } = await loadModule("../src/managers/uiText.ts");
  for (const text of ["x11_gst failed", "Xorg session", "xrandr missing"]) {
    assert.doesNotMatch(safeUiText(text), /x11|xorg|xrandr/i);
  }
  assert.equal(safeUiText("start refused"), "start refused");
  assert.equal(captureLabel("x11_gst"), "none");
  assert.deepEqual(["x11_gst", "evdi", "wayland_portal", "unsupported_host"].filter(isSupportedCaptureMode), ["evdi", "wayland_portal"]);
  // Free text from the daemon or the driver check passes the filter.
  assert.match(app, /\{safeUiText\(session\.error\(\)\)\}/);
  assert.match(card, /\{safeUiText\(props\.error\)\}/);
  assert.match(card, /\{safeUiText\(props\.view\.detail\)\}/);
  assert.match(settings, /availableBackends\.filter\(isSupportedCaptureMode\)\.map\(captureLabel\)/);
  assert.match(settings, /safeUiText\(doctor\(\)\?\.installHint \?\? ""\)/);
});

test("legacy notice implementation is retained but not registered in app builder", () => {
  assert.match(native, /fn show_x11_startup_notice_window\(/);
  const builder = native.slice(native.indexOf("fn main() {"));
  assert.doesNotMatch(builder, /show_x11_startup_notice_window\(/);
  assert.doesNotMatch(builder, /should_show_x11_startup_notice\(/);
});
