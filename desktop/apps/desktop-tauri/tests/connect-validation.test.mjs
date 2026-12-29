import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const raw = readFileSync(new URL("../src/managers/connectValidation.ts", import.meta.url), "utf8");
const js = ts.transpileModule(raw, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2020 },
}).outputText;
const { validateConnectForm } = await import(`data:text/javascript;base64,${Buffer.from(js).toString("base64")}`);
const profile = { key: "p1", backend: "evdi", encoder: "h264" };
const base = {
  captureBackend: "evdi",
  encoder: "h264",
  qualityMode: "manual",
  profileKey: "",
  profiles: [profile],
  manualFps: 60,
  manualMbps: 10,
};

test("valid manual and adaptive configurations", () => {
  assert.deepEqual(validateConnectForm(base), []);
  assert.deepEqual(validateConnectForm({ ...base, qualityMode: "adaptive" }), []);
});

test("profile mode blocks when profile missing or stale", () => {
  assert.match(validateConnectForm({ ...base, qualityMode: "profile" }).join(" "), /Select a saved profile/);
  assert.match(validateConnectForm({ ...base, qualityMode: "profile", profileKey: "missing" }).join(" "), /no longer available/);
  assert.deepEqual(validateConnectForm({ ...base, qualityMode: "profile", profileKey: "p1" }), []);
});

test("wrong codec/backend in profile is rejected", () => {
  assert.match(validateConnectForm({ ...base, qualityMode: "profile", profileKey: "p1", encoder: "h265" }).join(" "), /video format/);
  assert.match(validateConnectForm({ ...base, qualityMode: "profile", profileKey: "p1", captureBackend: "wayland_portal" }).join(" "), /different way of capturing the screen/);
});

test("no backend/codec or invalid manual values cannot connect", () => {
  const errors = validateConnectForm({ ...base, captureBackend: null, encoder: "", manualFps: 1000, manualMbps: 500 });
  assert.equal(errors.length, 4);
});

test("profiles come from the real capture method and late answers are dropped", () => {
  const dialog = readFileSync(new URL("../src/components/OptionsDialog.tsx", import.meta.url), "utf8");
  assert.match(dialog, /const backend = createMemo\(\(\) => resolveUseBackend\("extend", options\(\), props\.probe\)\);/);
  assert.match(dialog, /props\.loadProfiles\(current\)/);
  assert.equal((dialog.match(/if \(id === request\)/g) || []).length, 2);
  assert.match(dialog, /disabled=\{problems\(\)\.length > 0\}/);
});
