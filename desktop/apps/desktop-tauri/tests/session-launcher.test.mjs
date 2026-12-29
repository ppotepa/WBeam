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
  const world = { devices: [device()], probe: probe("evdi", ["evdi"]), service, version: "1", requests: [], doctorCalls: 0, ...over };
  const api = {
    getServiceStatus: async () => world.service,
    getHostProbe: async () => world.probe,
    getDevices: async () => {
      world.onList?.(world);
      return { hostApkVersion: "1", daemonApkVersion: world.version, devices: world.devices, error: world.listError ?? null };
    },
    getStreamStats: async () => null,
    getEvdiDepsDoctor: async () => { world.doctorCalls += 1; return world.doctor ? world.doctor() : { ok: true, message: "" }; },
    listTrainedProfiles: async () => { world.profileReads = (world.profileReads ?? 0) + 1; return world.profiles ?? []; },
    connectDevice: async (target, displayMode, config) => {
      world.requests.push({ serial: target.serial, displayMode, config });
      await world.onConnect?.(target);
    },
  };
  const session = createSessionManager(api);
  await session.refreshSnapshot({ forceDevices: true });
  return { world, session, launcher: createSessionLauncher(api, session) };
}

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
  world.devices = [device({ apkMatchesDaemon: false })];
  await session.refreshSnapshot({ forceDevices: true });
  assert.match((await launcher.start("tablet", "extend", defaults)).error, /needs an update/);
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
  assert.equal((await launcher.startAll(() => defaults)).started, 1);
  assert.equal(world.requests[0].config.captureBackend, "evdi");
  const mirrorOnly = await setup({ probe: probe(undefined, ["wayland_portal"], { portalCanExtend: false }) });
  assert.equal((await mirrorOnly.launcher.start("tablet", "extend", defaults)).ok, false);
  assert.equal((await mirrorOnly.launcher.start("tablet", "mirror", defaults)).ok, true);
});

test("legacy X11 capture is never started", async () => {
  const { world, launcher } = await setup({ probe: probe("x11_gst", ["x11_gst"]) });
  assert.equal((await launcher.start("tablet", "extend", defaults)).ok, false);
  assert.equal((await launcher.start("tablet", "mirror", defaults)).ok, false);
  assert.equal((await launcher.startAll(() => defaults)).started, 0);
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
  assert.deepEqual(result, { started: 2, skipped: 1, failed: 1, reason: "" });
  assert.deepEqual(world.requests.map((r) => r.serial), ["a", "b", "d"]);
  assert.ok(world.requests.every((r) => r.config.captureBackend === "evdi" && r.config.runtimeProfile === "adaptive"));
});

test("starting all stops when the driver disappears or its check fails", async () => {
  const two = { devices: [device({ serial: "a" }), device({ serial: "b" })] };
  const lost = await setup({ ...two, onConnect: async () => { lost.world.probe = probe("wayland_portal", ["wayland_portal"]); } });
  assert.deepEqual(await lost.launcher.startAll(() => defaults), { started: 1, skipped: 1, failed: 0, reason: "" });
  const broken = await setup({ ...two, doctor: async () => ({ ok: false, message: "missing library" }) });
  assert.match((await broken.launcher.startAll(() => defaults)).reason, /missing library/);
  assert.deepEqual(broken.world.requests, []);
});

test("several devices need the driver, one can use either method", () => {
  const portal = probe("wayland_portal", ["wayland_portal"]);
  assert.equal(decideAutoConnectBackend(probe(), 2).backend, "evdi");
  assert.equal(decideAutoConnectBackend(portal, 2).backend, null);
  assert.match(decideAutoConnectBackend(portal, 2).reason, /require EVDI/);
  assert.equal(decideAutoConnectBackend(portal, 1).backend, "wayland_portal");
  assert.equal(decideAutoConnectBackend(probe("x11_gst", ["x11_gst"]), 1).backend, null);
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
  assert.equal((await launcher.startAll((serial) => chosen[serial])).started, 2);
  assert.deepEqual(world.requests.map((r) => [r.serial, r.config]), [
    ["a", { captureBackend: "evdi", runtimeProfile: "adaptive", encoder: "h265", size: "2560x1600", touch: true }],
    ["b", { captureBackend: "evdi", runtimeProfile: "adaptive", encoder: "h264", size: "1280x720", touch: true }],
  ]);
});

test("a saved profile that cannot be used fails only its own device", async () => {
  const { world, session, launcher } = await setup({
    devices: [device({ serial: "a", deviceId: "a" }), device({ serial: "b", deviceId: "b", streamPort: 5003 })],
  });
  const missing = { ...defaults, quality: "profile", profileKey: "gone" };
  const result = await launcher.startAll((serial) => (serial === "a" ? missing : defaults));
  assert.deepEqual(result, { started: 1, skipped: 0, failed: 1, reason: "" });
  assert.deepEqual(world.requests.map((r) => r.serial), ["b"]);
  assert.match(session.deviceActionErrors().a, /saved quality profile/);
});

test("starting all reads the saved profiles once, and only when a device uses one", async () => {
  const profile = { ...defaults, quality: "profile", profileKey: "p1" };
  const { world, launcher } = await setup({
    devices: [device({ serial: "a", deviceId: "a" }), device({ serial: "b", deviceId: "b", streamPort: 5003 })],
    profiles: [{ key: "p1", backend: "evdi" }],
  });
  assert.equal((await launcher.startAll(() => profile)).started, 2);
  assert.equal(world.profileReads, 1);
  assert.deepEqual(world.requests.map((r) => r.config.profileName), ["p1", "p1"]);
  const plain = await setup({ devices: [device({ serial: "a", deviceId: "a" })] });
  await plain.launcher.startAll(() => defaults);
  assert.equal(plain.world.profileReads, undefined);
});

test("a profile measured for the other capture method starts under the method that is used", async () => {
  const profiles = [
    { key: "evdi-h264-20mbps-60fps", name: "evdi", backend: "evdi", encoder: "h264" },
    { key: "wayland_portal-h264-20mbps-60fps", name: "portal", backend: "wayland_portal", encoder: "h264" },
  ];
  const { world, launcher } = await setup({
    devices: [device({ serial: "a", deviceId: "a" }), device({ serial: "b", deviceId: "b", streamPort: 5003 })],
    profiles,
    probe: probe("evdi", ["evdi", "wayland_portal"]),
  });
  const portal = { ...defaults, backend: "wayland_portal", quality: "profile", profileKey: "wayland_portal-h264-20mbps-60fps" };
  const result = await launcher.startAll((serial) => (serial === "a" ? portal : { ...defaults, quality: "profile", profileKey: "evdi-h264-20mbps-60fps" }));
  assert.deepEqual(result, { started: 2, skipped: 0, failed: 0, reason: "" });
  assert.deepEqual(world.requests.map((r) => r.config.profileName), ["evdi-h264-20mbps-60fps", "evdi-h264-20mbps-60fps"]);
  // Later, a single start on the portal uses the same profile under its own key.
  world.requests.length = 0;
  assert.equal((await launcher.start("a", "extend", portal)).ok, true);
  assert.equal(world.requests[0].config.captureBackend, "wayland_portal");
  assert.equal(world.requests[0].config.profileName, "wayland_portal-h264-20mbps-60fps");
});
