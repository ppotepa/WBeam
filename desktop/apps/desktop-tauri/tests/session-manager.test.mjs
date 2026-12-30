import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { createSessionManager } = await loadModule("../src/managers/sessionManager.ts");

const device = { serial: "usb-1", deviceClass: "Phone", streamState: "IDLE" };
const service = { available: true, installed: true, active: true, enabled: true, summary: "running" };
const probe = { reachable: true, supported: true, os: "linux", session: "wayland", desktop: "gnome", captureMode: "wayland_portal", availableBackends: ["wayland_portal"], evdiAvailable: false };
function api(overrides = {}) {
  return {
    getServiceStatus: async () => service,
    getHostProbe: async () => probe,
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [device], error: null }),
    connectDevice: async () => {},
    disconnectDevice: async () => {},
    ...overrides,
  };
}

test("failed connect returns a failure and survives silent refresh", async () => {
  const session = createSessionManager(api({ connectDevice: async () => { throw new Error("USB denied"); } }));
  await session.refreshSnapshot({ forceDevices: true });
  const result = await session.connectDevice(device, "duplicate");
  assert.equal(result.ok, false);
  assert.equal(result.serial, device.serial);
  assert.equal(result.error, "USB denied");
  assert.equal(session.deviceActionErrors()[device.serial], "USB denied");
  await session.refreshSnapshot({ silent: true, forceDevices: true });
  assert.equal(session.deviceActionErrors()[device.serial], "USB denied");
});

test("daemon response with error and devices: [] also preserves previous snapshot", async () => {
  let failing = false;
  const session = createSessionManager(api({
    getDevices: async () => failing
      ? { hostApkVersion: "", daemonApkVersion: "", devices: [], error: "ADB devices failed" }
      : { hostApkVersion: "1", daemonApkVersion: "1", devices: [device], error: null },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  failing = true;
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.devices().length, 1);
  assert.equal(session.deviceSnapshotStale(), true);
  assert.match(session.refreshError(), /ADB devices failed/);
});

test("transient device poll failure retains last snapshot with stale flag", async () => {
  let failing = false;
  const session = createSessionManager(api({
    getDevices: async () => {
      if (failing) throw new Error("ADB offline");
      return { hostApkVersion: "1", daemonApkVersion: "1", devices: [device], error: null };
    },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.devices().length, 1);
  failing = true;
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.devices().length, 1);
  assert.equal(session.deviceSnapshotStale(), true);
  assert.match(session.refreshError(), /ADB offline/);
  failing = false;
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.deviceSnapshotStale(), false);
  assert.equal(session.refreshError(), "");
});

test("accepted start does not pretend that streaming was confirmed", async () => {
  const session = createSessionManager(api());
  await session.refreshSnapshot({ forceDevices: true });
  const result = await session.connectDevice(device, "duplicate");
  assert.deepEqual(result, { ok: true, action: "connect", serial: "usb-1", state: "accepted" });
  assert.equal(session.devices()[0].streamState, "IDLE");
});

test("duplicate device actions are guarded while the first is pending", async () => {
  let release;
  const blocked = new Promise((resolve) => { release = resolve; });
  const session = createSessionManager(api({ connectDevice: () => blocked }));
  const first = session.connectDevice(device, "duplicate");
  const second = await session.disconnectDevice(device);
  assert.equal(second.ok, false);
  assert.match(second.error, /still running/);
  release();
  assert.equal((await first).ok, true);
  assert.equal(session.deviceActionBusy().length, 0);
});

test("manual Refresh during silent poll queues a forced follow-up instead of disappearing", async () => {
  let releaseFirst;
  let startedFirst;
  const firstInFlight = new Promise((resolve) => { startedFirst = resolve; });
  const holdFirst = new Promise((resolve) => { releaseFirst = resolve; });
  let requests = 0;
  const session = createSessionManager(api({
    getDevices: async () => {
      requests++;
      if (requests === 1) {
        startedFirst();
        await holdFirst;
      }
      return { hostApkVersion: "1", daemonApkVersion: "1", devices: [device], error: null };
    },
  }));
  const background = session.refreshSnapshot({ silent: true, forceDevices: false });
  await firstInFlight;
  const manual = session.refreshSnapshot();
  assert.equal(manual, background);
  assert.equal(session.refreshing(), true);
  releaseFirst();
  await manual;
  assert.equal(requests, 2, "manual request must execute despite initial poll being in flight");
  assert.equal(session.refreshInFlight(), false);
  assert.equal(session.refreshing(), false);
});

test("repeated focus/visibility requests during a poll coalesce into one pass", async () => {
  let releaseFirst;
  let startedFirst;
  const firstInFlight = new Promise((resolve) => { startedFirst = resolve; });
  const holdFirst = new Promise((resolve) => { releaseFirst = resolve; });
  let requests = 0;
  const session = createSessionManager(api({
    getDevices: async () => {
      requests++;
      if (requests === 1) {
        startedFirst();
        await holdFirst;
      }
      return { hostApkVersion: "1", daemonApkVersion: "1", devices: [device], error: null };
    },
  }));
  const background = session.refreshSnapshot({ silent: true, forceDevices: false });
  await firstInFlight;
  void session.refreshSnapshot({ silent: true, forceDevices: true });
  void session.refreshSnapshot({ silent: true, forceDevices: true });
  releaseFirst();
  await background;
  assert.equal(requests, 2);
});

test("older background service response cannot undo a newer action read", async () => {
  let resolveOld;
  let notifyFirst;
  const firstStarted = new Promise((resolve) => { notifyFirst = resolve; });
  const old = new Promise((resolve) => { resolveOld = resolve; });
  const latest = { ...service, active: true, summary: "latest running" };
  let reads = 0;
  const session = createSessionManager(api({
    getServiceStatus: async () => {
      if (++reads === 1) {
        notifyFirst();
        return await old;
      }
      return latest;
    },
  }));
  const background = session.refreshSnapshot({ silent: true, forceDevices: true });
  await firstStarted;
  assert.equal((await session.connectDevice(device, "duplicate")).ok, true);
  assert.equal(session.service().summary, "latest running");
  resolveOld({ ...service, active: false, summary: "old stopped" });
  await background;
  assert.equal(session.service().summary, "latest running");
});

test("stale probe rejection must not reset a newer supported backend", async () => {
  let rejectOld;
  let notifyFirst;
  const firstStarted = new Promise((resolve) => { notifyFirst = resolve; });
  const stale = new Promise((_resolve, reject) => { rejectOld = reject; });
  const latest = { ...probe, captureMode: "evdi", availableBackends: ["evdi"], evdiAvailable: true };
  let reads = 0;
  const session = createSessionManager(api({
    getHostProbe: async () => {
      if (++reads === 1) {
        notifyFirst();
        return await stale;
      }
      return latest;
    },
  }));
  const background = session.refreshSnapshot({ silent: true, forceDevices: true });
  await firstStarted;
  assert.equal((await session.connectDevice(device, "duplicate")).ok, true);
  assert.equal(session.hostProbe().captureMode, "evdi");
  rejectOld(new Error("old probe timed out"));
  await background;
  assert.equal(session.hostProbe().captureMode, "evdi");
  assert.deepEqual(session.hostProbe().availableBackends, ["evdi"]);
});

test("service action updates the cached key so polling can detect a changed daemon", async () => {
  let reported = service;
  const stopped = { ...service, active: false, summary: "stopped" };
  const session = createSessionManager(api({
    getServiceStatus: async () => reported,
    serviceAction: async () => stopped,
  }));
  await session.refreshSnapshot();
  await session.callServiceAction("service_stop");
  assert.equal(session.service().active, false);
  // For example, a service restarted outside the UI after the action.
  reported = { ...service };
  await session.refreshSnapshot();
  assert.equal(session.service().active, true);
  assert.equal(session.service().summary, "running");
});

test("an update of the service is one action, so that nothing can stop between the old and the new one", async () => {
  const actions = [];
  const session = createSessionManager(api({
    serviceAction: async (action) => { actions.push(action); return service; },
  }));
  await session.refreshSnapshot();
  await session.upgradeService();
  assert.deepEqual(actions, ["service_update"]);
});

test("no second update is asked for while the new service does not answer yet", async () => {
  let restarting = false;
  const session = createSessionManager(api({
    serviceAction: async () => { restarting = true; return service; },
    getDevices: async () => {
      if (restarting) throw new Error("connection refused");
      return { hostApkVersion: "2", daemonApkVersion: "1", devices: [device], error: null };
    },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  await session.upgradeService();
  assert.equal(session.daemonVersion(), "");
});

test("service action cannot be overwritten by an older pending poll", async () => {
  let resolveOld;
  let notifyFirst;
  const firstStarted = new Promise((resolve) => { notifyFirst = resolve; });
  const old = new Promise((resolve) => { resolveOld = resolve; });
  const stopped = { ...service, active: false, summary: "stopped by user" };
  let reads = 0;
  const session = createSessionManager(api({
    getServiceStatus: async () => {
      if (++reads === 1) {
        notifyFirst();
        return await old;
      }
      return stopped;
    },
    serviceAction: async () => stopped,
  }));
  const background = session.refreshSnapshot({ silent: true, forceDevices: true });
  await firstStarted;
  await session.callServiceAction("service_stop");
  assert.equal(session.service().summary, "stopped by user");
  resolveOld({ ...service, summary: "pre-action running" });
  await background;
  assert.equal(session.service().summary, "stopped by user");
});

test("a failed check before connecting reports the reason and sends nothing", async () => {
  let sent = 0;
  const session = createSessionManager(api({ connectDevice: async () => { sent += 1; } }));
  await session.refreshSnapshot({ forceDevices: true });
  const result = await session.connectDevice(device, "virtual_monitor", undefined, async () => {
    assert.deepEqual(session.deviceActionBusy(), ["usb-1:connect"]);
    throw new Error("driver missing");
  });
  assert.equal(result.error, "driver missing");
  assert.equal(sent, 0);
  assert.deepEqual(session.deviceActionBusy(), []);
});

test("a start installs the app first, says so, and stops at a failed installation", async () => {
  const steps = [];
  let fail = true;
  let session;
  session = createSessionManager(api({
    installApp: async () => {
      steps.push(["install", ...session.deviceActionBusy()]);
      if (fail) throw new Error("blocked by the device");
    },
    connectDevice: async () => { steps.push(["start", ...session.deviceActionBusy()]); },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  const go = () => session.connectDevice(device, "virtual_monitor", undefined, undefined, "install");
  assert.equal((await go()).ok, false);
  assert.equal(session.deviceActionErrors()[device.serial], "blocked by the device");
  assert.deepEqual(session.deviceActionBusy(), []);
  fail = false;
  assert.equal((await go()).ok, true);
  assert.deepEqual(steps, [["install", "usb-1:install"], ["install", "usb-1:install"], ["start", "usb-1:connect"]]);
});

test("live numbers are read only for running streams and never raise an error", async () => {
  let streamState = "IDLE";
  let broken = false;
  const asked = [];
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState }], error: null }),
    getStreamStats: async (d) => { asked.push(d.serial); if (broken) throw new Error("no answer"); return { framesSent: 5 }; },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(asked, []);
  streamState = "STREAMING";
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.streamStats()[device.serial].framesSent, 5);
  broken = true;
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(session.streamStats(), {});
  assert.equal(session.refreshError(), "");
});

test("a start counts as slow only while the same start goes on", async (t) => {
  t.mock.timers.enable({ apis: ["Date"], now: 1_000 });
  let streamState = "STARTING";
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState }], error: null }),
  }));
  const after = async (ms) => { t.mock.timers.tick(ms); await session.refreshSnapshot({ forceDevices: true }); return session.slowStarts(); };
  assert.deepEqual(await after(0), []);
  assert.deepEqual(await after(9_000), []);
  assert.deepEqual(await after(1_500), [device.serial]);
  streamState = "STREAMING";
  assert.deepEqual(await after(1_000), []);
  streamState = "STARTING";
  assert.deepEqual(await after(1_000), []);
});

test("a hidden window asks for no live numbers", async () => {
  const asked = [];
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState: "STREAMING" }], error: null }),
    getStreamStats: async (d) => { asked.push(d.serial); return { framesSent: 5 }; },
  }));
  globalThis.document = { hidden: true };
  try {
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    assert.deepEqual(asked, []);
    globalThis.document.hidden = false;
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    assert.deepEqual(asked, [device.serial]);
  } finally {
    delete globalThis.document;
  }
});

test("the reason of a failed start is read until the session is stopped", async () => {
  const asked = [];
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState: "IDLE" }], error: null }),
    getStreamStats: async (d) => { asked.push(d.serial); return { lastError: "no permission" }; },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(asked, []);
  await session.connectDevice(device, "virtual_monitor");
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal(session.streamStats()[device.serial].lastError, "no permission");
  await session.disconnectDevice(device);
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(session.streamStats(), {});
});

test("devices that still need permission are listed separately", async () => {
  const session = createSessionManager(api({
    getDevices: async () => ({
      hostApkVersion: "1", daemonApkVersion: "1", devices: [], error: null,
      unreadyDevices: [{ serial: "R58M", state: "unauthorized" }],
    }),
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(session.devices(), []);
  assert.deepEqual(session.unreadyDevices(), [{ serial: "R58M", state: "unauthorized" }]);
});

test("a stopped device shows its new state before its card is released", async () => {
  let streamState = "STREAMING";
  const list = () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState }], error: null });
  const waiting = [];
  let slow = false;
  const session = createSessionManager(api({
    getDevices: () => {
      const seen = list();
      return slow ? new Promise((resolve) => waiting.push(() => resolve(seen))) : Promise.resolve(seen);
    },
    disconnectDevice: async () => { streamState = "IDLE"; },
  }));
  await session.refreshSnapshot({ forceDevices: true });

  // A periodic read that began before Stop comes back after it.
  slow = true;
  const periodic = session.refreshSnapshot({ silent: true, forceDevices: true });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(waiting.length, 1);
  slow = false;
  await session.disconnectDevice(device);
  assert.equal(session.devices()[0].streamState, "IDLE");
  assert.deepEqual(session.deviceActionBusy(), []);
  waiting[0]();
  await periodic;
  assert.equal(session.devices()[0].streamState, "IDLE");
});

test("a start that timed out leaves the card once the device shows STREAMING", async () => {
  let state = "IDLE";
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState: state }], error: null }),
    connectDevice: async () => { throw new Error("device_connect timeout after 45000ms"); },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal((await session.connectDevice(device, "virtual_monitor")).ok, false);
  assert.equal(session.deviceActionErrors()[device.serial], "device_connect timeout after 45000ms");
  state = "STREAMING";
  await session.refreshSnapshot({ silent: true, forceDevices: true });
  assert.equal(session.deviceActionErrors()[device.serial], undefined);
});

test("an error the launcher sets on a streaming device is removed by the next list", async () => {
  let state = "IDLE";
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState: state }], error: null }),
  }));
  await session.refreshSnapshot({ forceDevices: true });
  session.setDeviceActionError(device.serial, "The device list is out of date.");
  state = "STREAMING";
  await session.refreshSnapshot({ silent: true, forceDevices: true });
  assert.equal(session.deviceActionErrors()[device.serial], undefined);
});

test("a failed disconnect stays on the card while the device is still streaming", async () => {
  const session = createSessionManager(api({
    getDevices: async () => ({ hostApkVersion: "1", daemonApkVersion: "1", devices: [{ ...device, streamState: "STREAMING" }], error: null }),
    disconnectDevice: async () => { throw new Error("device_disconnect timeout after 8000ms"); },
  }));
  await session.refreshSnapshot({ forceDevices: true });
  assert.equal((await session.disconnectDevice(device)).ok, false);
  await session.refreshSnapshot({ silent: true, forceDevices: true });
  assert.equal(session.deviceActionErrors()[device.serial], "device_disconnect timeout after 8000ms");
});

test("a device that is back under another serial keeps what was started on it", async () => {
  const session = createSessionManager(api());
  const before = { ...device, serial: "adb-TESTPAD1-aB3dE9._adb-tls-connect._tcp", deviceId: "TESTPAD1" };
  const after = { ...before, serial: "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp" };
  await session.connectDevice(before, "virtual_monitor");
  assert.equal(session.startedSession(after)?.displayMode, "virtual_monitor");
  assert.equal(session.startedSession({ ...device, deviceId: "TESTPAD2" }), undefined);
  // A read that failed leaves the device without its id for a moment.
  assert.equal(session.startedSession({ ...before, deviceId: before.serial })?.displayMode, "virtual_monitor");
  await session.disconnectDevice(after);
  assert.equal(session.startedSession(before), undefined);
  assert.equal(session.startedSession({ ...before, deviceId: before.serial }), undefined);
});
