import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { createEvdiSetup } = await loadModule("../src/managers/evdiSetup.ts");
const tick = (ms = 0) => new Promise((resolve) => { setTimeout(resolve, ms); });
const status = (over = {}) => ({ running: true, done: false, success: false, message: "working", logs: ["line"], ...over });

function setup(over = {}) {
  const calls = { installed: 0, started: 0 };
  const api = {
    getEvdiDepsDoctor: async () => ({ ok: true, message: "ready", missingDeps: [], installHint: "", actionable: false }),
    startVirtualDepsInstall: async () => { calls.started += 1; return "ok"; },
    getVirtualDepsInstallStatus: async () => status({ running: false, done: true, success: true }),
    ...over,
  };
  return { calls, evdi: createEvdiSetup(api, { onInstalled: () => { calls.installed += 1; } }) };
}

test("a successful installation checks the driver again", async () => {
  const { calls, evdi } = setup();
  await evdi.runInstall();
  assert.equal(evdi.install().success, true);
  assert.equal(evdi.installing(), false);
  assert.equal(evdi.doctor().ok, true);
  assert.equal(calls.installed, 1);
});

test("a pause reported as not running is not the end", async () => {
  const answers = [status({ running: false }), status({ running: false, done: true, success: true })];
  const { evdi } = setup({ getVirtualDepsInstallStatus: async () => answers.shift() });
  await evdi.runInstall();
  assert.equal(evdi.installing(), true);
  await tick(700);
  assert.equal(evdi.install().success, true);
});

test("a second installation is not started while one runs", async () => {
  const { calls, evdi } = setup({ getVirtualDepsInstallStatus: async () => status() });
  await evdi.runInstall();
  await evdi.runInstall();
  assert.equal(calls.started, 1);
  evdi.dispose();
});

test("losing contact does not claim a result", async () => {
  const { calls, evdi } = setup({ getVirtualDepsInstallStatus: async () => { throw new Error("gone"); } });
  await evdi.runInstall();
  assert.equal(evdi.install().success, false);
  assert.match(evdi.install().message, /result is unknown/);
  assert.equal(calls.installed, 0);
});

test("a failed check is reported as not ready", async () => {
  const { evdi } = setup({ getEvdiDepsDoctor: async () => { throw new Error("no script"); } });
  await evdi.check();
  assert.equal(evdi.doctor().ok, false);
  assert.match(evdi.doctor().message, /no script/);
  assert.equal(evdi.checking(), false);
});

test("only the newest check counts", async () => {
  const waiting = [];
  const { evdi } = setup({ getEvdiDepsDoctor: () => new Promise((resolve) => { waiting.push(resolve); }) });
  const first = evdi.check();
  const second = evdi.check();
  waiting[1]({ ok: true, message: "new" });
  waiting[0]({ ok: false, message: "old" });
  await Promise.all([first, second]);
  assert.equal(evdi.doctor().message, "new");
});
