import assert from "node:assert/strict";
import test from "node:test";
import { device, probe } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const { createSessionLauncher } = await loadModule("../src/managers/sessionLauncher.ts");
const { createSessionManager } = await loadModule("../src/managers/sessionManager.ts");
const { decideAutoConnectBackend } = await loadModule("../src/managers/autoconnectPolicy.ts");
const { DEFAULT_SESSION_OPTIONS: defaults } = await loadModule("../src/managers/sessionOptions.ts");

const service = { available: true, installed: true, active: true, enabled: true, summary: "running" };

// Real session manager and launcher on a fake native layer.
async function setup(over = {}) {
  const world = { devices: [device()], probe: probe("evdi", ["evdi"]), service, version: "1", requests: [], installs: [], doctorCalls: 0, ...over };
  const api = {
    getServiceStatus: async () => world.service,
    getHostProbe: async () => world.probe,
    getDevices: async () => {
      world.onList?.(world);
      return { hostApkVersion: "1", daemonApkVersion: world.version, devices: world.devices, error: world.listError ?? null };
    },
    getStreamStats: async () => null,
    getEvdiDepsDoctor: async () => { world.doctorCalls += 1; return world.doctor ? world.doctor() : { ok: true, message: "" }; },
    installApp: async (target, replace) => {
      world.installs.push({ serial: target.serial, replace, startedBefore: world.requests.length });
      await world.onInstall?.(replace);
    },
    connectDevice: async (target, displayMode, config) => {
      world.requests.push({ serial: target.serial, displayMode, config });
      await world.onConnect?.(target);
    },
  };
  const session = createSessionManager(api);
  await session.refreshSnapshot({ forceDevices: true });
  return { world, session, launcher: createSessionLauncher(api, session) };
}

test("a device on the cable and over Wi-Fi gets one picture, not two", async () => {
  const wifi = (over) => device({ serial: "192.0.2.20:41234", deviceId: "TESTPAD1/00112233", ...over });
  const cable = (over) => device({ serial: "usb:TESTPAD1", deviceId: "usb:TESTPAD1", usbState: "ready", ...over });
  const { world, session, launcher } = await setup({ devices: [wifi(), cable()] });
  assert.deepEqual(launcher.eligible().map((found) => found.serial), ["usb:TESTPAD1"]);
  assert.equal(launcher.canStartByItself(wifi(), "extend", defaults), true);
  world.devices = [wifi(), cable({ streamState: "STREAMING" })];
  await session.refreshSnapshot({ forceDevices: true });
  assert.deepEqual(launcher.eligible(), []);
  assert.equal(launcher.canStartByItself(wifi(), "extend", defaults), false);
});

test("extending uses the driver and asks for a new display", async () => {
  const { world, launcher } = await setup();
  const result = await launcher.start("tablet", "extend", defaults);
  assert.equal(result.ok, true);
  assert.equal(world.doctorCalls, 1);
  assert.deepEqual(world.requests, [{
    serial: "tablet", displayMode: "virtual_monitor",
    config: { captureBackend: "evdi", encoder: "h264", runtimeProfile: "adaptive", touch: true },
  }]);
});

test("mirroring uses desktop screen sharing even if the driver is preferred", async () => {
  const { world, launcher } = await setup({ probe: probe() });
  await launcher.start("tablet", "mirror", { ...defaults, backend: "evdi" });
  assert.equal(world.requests[0].displayMode, "duplicate");
  assert.equal(world.requests[0].config.captureBackend, "wayland_portal");
  assert.equal(world.doctorCalls, 0);
});

test("a failed or unavailable driver check never starts a stream", async () => {
  for (const doctor of [
    async () => ({ ok: false, message: "missing library" }),
    async () => { throw new Error("no answer"); },
  ]) {
    const { world, session, launcher } = await setup({ doctor });
    const result = await launcher.start("tablet", "extend", defaults);
    assert.equal(result.ok, false);
    assert.deepEqual(world.requests, []);
    assert.match(session.deviceActionErrors().tablet, /missing library|no answer/);
    assert.deepEqual(session.deviceActionBusy(), []);
  }
});

test("a second click during the driver check does not start twice", async () => {
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const { world, launcher } = await setup({ doctor: async () => { await gate; return { ok: true, message: "" }; } });
  const first = launcher.start("tablet", "extend", defaults);
  const second = await launcher.start("tablet", "extend", defaults);
  assert.equal(second.ok, false);
  release();
  assert.equal((await first).ok, true);
  assert.equal(world.requests.length, 1);
});

test("the current device decides, not the one the card was drawn with", async () => {
  const { world, session, launcher } = await setup();
  world.devices = [device({ apkInstalled: false })];
  await session.refreshSnapshot({ forceDevices: true });
  assert.match((await launcher.start("tablet", "extend", defaults, { automatic: true })).error, /not installed/);
  world.devices = [];
  await session.refreshSnapshot({ forceDevices: true });
  assert.match((await launcher.start("tablet", "extend", defaults)).error, /disconnected/);
  world.listError = "adb failed";
  await session.refreshSnapshot({ forceDevices: true });
  assert.match((await launcher.start("tablet", "extend", defaults)).error, /out of date/);
  assert.deepEqual(world.requests, []);
});

test("extending works by itself where screen sharing can only mirror", async () => {
  const { world, launcher } = await setup({ probe: probe(undefined, undefined, { portalCanExtend: false }) });
  assert.equal((await launcher.start("tablet", "extend", defaults)).ok, true);
  assert.equal(world.requests[0].config.captureBackend, "evdi");
  world.requests.length = 0;
  assert.equal((await launcher.startAll(() => defaults)).started.length, 1);
  assert.equal(world.requests[0].config.captureBackend, "evdi");
  const mirrorOnly = await setup({ probe: probe(undefined, ["wayland_portal"], { portalCanExtend: false }) });
  assert.equal((await mirrorOnly.launcher.start("tablet", "extend", defaults)).ok, false);
  assert.equal((await mirrorOnly.launcher.start("tablet", "mirror", defaults)).ok, true);
});

test("a way of capturing that the panel does not know is never used", async () => {
  const { world, launcher } = await setup({ probe: probe("other", ["other"]) });
  assert.equal((await launcher.start("tablet", "extend", defaults)).ok, false);
  assert.equal((await launcher.start("tablet", "mirror", defaults)).ok, false);
  assert.equal((await launcher.startAll(() => defaults)).started.length, 0);
  assert.deepEqual(world.requests, []);
});

test("starting all looks again before each device and counts the results", async () => {
  const names = ["a", "b", "c", "d"];
  const { world, launcher } = await setup({
    devices: [...names.map((serial) => device({ serial })), device({ serial: "old", apkMatchesDaemon: false })],
    onConnect: async (target) => {
      if (target.serial === "a") world.devices = world.devices.filter((d) => d.serial !== "c");
      if (target.serial === "b") throw new Error("start refused");
    },
  });
  const result = await launcher.startAll(() => defaults);
  // Only what did start is remembered as used that way.
  assert.deepEqual(result, { started: ["a", "d", "old"], skipped: 1, failed: 1, reason: "" });
  assert.deepEqual(world.requests.map((r) => r.serial), ["a", "b", "d", "old"]);
  assert.deepEqual(world.installs.map((i) => i.serial), ["old"]);
  assert.ok(world.requests.every((r) => r.config.captureBackend === "evdi" && r.config.runtimeProfile === "adaptive"));
});

test("starting all stops when the driver disappears or its check fails", async () => {
  const two = { devices: [device({ serial: "a" }), device({ serial: "b" })] };
  const lost = await setup({ ...two, onConnect: async () => { lost.world.probe = probe("wayland_portal", ["wayland_portal"]); } });
  assert.deepEqual(await lost.launcher.startAll(() => defaults), { started: ["a"], skipped: 1, failed: 0, reason: "" });
  const broken = await setup({ ...two, doctor: async () => ({ ok: false, message: "missing library" }) });
  assert.match((await broken.launcher.startAll(() => defaults)).reason, /missing library/);
  assert.deepEqual(broken.world.requests, []);
});

test("several devices need the driver, one can use either method", () => {
  const portal = probe("wayland_portal", ["wayland_portal"]);
  assert.equal(decideAutoConnectBackend(probe(), 2).backend, "evdi");
  assert.equal(decideAutoConnectBackend(portal, 2).backend, null);
  assert.match(decideAutoConnectBackend(portal, 2).reason, /display driver/);
  assert.equal(decideAutoConnectBackend(portal, 1).backend, "wayland_portal");
  assert.equal(decideAutoConnectBackend(probe("other", ["other"]), 1).backend, null);
});

test("GNOME's own display needs no driver for one device or several", () => {
  const gnome = probe("wayland_portal", ["gnome", "wayland_portal"], { portalCanExtend: false });
  assert.equal(decideAutoConnectBackend(gnome, 1).backend, "gnome");
  assert.equal(decideAutoConnectBackend(gnome, 2).backend, "gnome");
});

test("starting all devices keeps touch off where it was switched off", async () => {
  const { world, launcher } = await setup({
    devices: [device({ serial: "a", deviceId: "a" }), device({ serial: "b", deviceId: "b", streamPort: 5003 })],
  });
  await launcher.startAll((serial) => ({ ...defaults, touch: serial !== "b" }));
  assert.deepEqual(world.requests.map((r) => [r.serial, r.config.touch]), [["a", true], ["b", undefined]]);
});

test("starting all gives each device its own size and format", async () => {
  const { world, launcher } = await setup({
    devices: [
      device({ serial: "a", deviceId: "a", resolution: "1600x2560", maxResolution: "1600x2560" }),
      device({ serial: "b", deviceId: "b", streamPort: 5003, resolution: "1200x1920", maxResolution: "1200x1920" }),
    ],
  });
  const chosen = {
    a: { ...defaults, sizeId: "device_current", codec: "h265" },
    b: { ...defaults, sizeId: "1280x720" },
  };
  assert.equal((await launcher.startAll((serial) => chosen[serial])).started.length, 2);
  assert.deepEqual(world.requests.map((r) => [r.serial, r.config]), [
    ["a", { captureBackend: "evdi", runtimeProfile: "adaptive", encoder: "h265", size: "2560x1600", touch: true }],
    ["b", { captureBackend: "evdi", runtimeProfile: "adaptive", encoder: "h264", size: "1280x720", touch: true }],
  ]);
});

test("a missing or old app is installed and then the picture starts, by itself only if there is one", async () => {
  const { world, session, launcher } = await setup({ devices: [device({ apkInstalled: false })] });
  assert.ok(!launcher.canStartByItself(world.devices[0], "extend", defaults));
  assert.equal((await launcher.start("tablet", "extend", defaults)).ok, true);
  assert.deepEqual(world.installs, [{ serial: "tablet", replace: false, startedBefore: 0 }]);
  assert.equal(world.requests.length, 1);
  world.devices = [device({ apkMatchesDaemon: false })];
  await session.refreshSnapshot({ forceDevices: true });
  assert.ok(launcher.canStartByItself(world.devices[0], "extend", defaults));
});

test("a failed installation starts nothing, and another's app is replaced only after a click", async () => {
  const foreign = () => { const error = new Error("signed by somebody else"); error.name = "ForeignApp"; throw error; };
  const { world, launcher } = await setup({
    devices: [device({ apkMatchesDaemon: false })],
    onInstall: (replace) => { if (!replace) foreign(); },
  });
  assert.equal((await launcher.start("tablet", "mirror", defaults, { automatic: true })).ok, false);
  assert.equal((await launcher.start("tablet", "extend", defaults)).ok, false);
  assert.deepEqual(world.requests, []);
  assert.equal(launcher.replaceable("tablet"), "extend");
  assert.ok(world.installs.every((install) => !install.replace));

  assert.equal((await launcher.start("tablet", launcher.replaceable("tablet"), defaults, { replace: true })).ok, true);
  assert.equal(world.installs.at(-1).replace, true);
  assert.equal(world.requests.length, 1);
  assert.equal(launcher.replaceable("tablet"), undefined);
});

test("an app is not installed while the service is older than this program", async () => {
  const { world, launcher } = await setup({ version: "0", devices: [device({ apkMatchesDaemon: false })] });
  assert.match((await launcher.start("tablet", "extend", defaults)).error, /Update the service first/);
  assert.deepEqual(world.installs, []);
});
