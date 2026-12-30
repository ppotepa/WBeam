import assert from "node:assert/strict";
import test from "node:test";
import { device, stats } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const { describeDevice, connectBlockReason, isWirelessSerial, unreadyDeviceHint } =
  await loadModule("../src/managers/deviceView.ts");

const view = (over = {}, deviceOver = {}) => describeDevice({
  device: device(deviceOver), serviceActive: true, daemonVersion: "1", backend: "evdi", ...over,
});

test("each situation leads to its own next step", () => {
  assert.equal(view().stage, "ready");
  assert.equal(view({ serviceActive: false }).stage, "waiting-service");
  assert.equal(view({ daemonVersion: "" }).stage, "waiting-service");
  assert.equal(view({}, { apkInstalled: false }).stage, "needs-app");
  assert.equal(view({ backend: null }).stage, "no-capture");
  assert.equal(view({}, { streamState: "STARTING" }).stage, "starting");
  assert.equal(view({}, { streamState: "RECONNECTING" }).title, "Reconnecting");
  assert.equal(view({}, { streamState: "ERROR" }).stage, "failed");
});

test("an outdated app is updated by a start, which is no fault", () => {
  const result = view({ daemonVersion: "0.2" }, { apkMatchesDaemon: false, apkVersion: "0.1" });
  assert.equal(result.stage, "needs-update");
  assert.equal(result.tone, "neutral");
});

test("a missing app can be installed before the service answers", () => {
  assert.equal(view({ daemonVersion: "" }, { apkInstalled: false }).stage, "needs-app");
});

test("a running stream shows measured values only", () => {
  const live = { streamState: "STREAMING" };
  const result = view({ stats: stats(), use: "extend" }, live);
  assert.equal(result.title, "Extra display is on");
  assert.equal(result.detail, "2560 × 1600, 60 fps, 14.2 Mbit/s");
  assert.equal(view({ stats: stats(), use: "mirror" }, live).title, "Mirroring a screen");
  assert.doesNotMatch(view({ stats: stats({ bitrateEstimated: true }) }, live).detail, /Mbit/);
  assert.match(view({ stats: stats({ latencyMs: 38.4 }) }, live).detail, /38 ms delay/);
});

test("a still screen is not reported as a fault", () => {
  const result = view({ stats: stats({ presentFps: 0, bitrateKbps: 12 }) }, { streamState: "STREAMING" });
  assert.equal(result.stage, "live");
  assert.equal(result.detail, "2560 × 1600, screen is still");
});

test("a stream without frames is not called working", () => {
  const live = { streamState: "STREAMING" };
  const silent = { presentFps: 0, framesSent: 0, clientReporting: false };
  assert.equal(view({ stats: stats({ ...silent, uptimeSec: 3 }) }, live).stage, "live");
  const noFrames = view({ stats: stats({ ...silent, uptimeSec: 14 }) }, live);
  assert.equal(noFrames.stage, "no-picture");
  assert.match(noFrames.detail, /Display settings/);
  // A mirrored screen is not a display that WayBeam made.
  assert.doesNotMatch(view({ stats: stats({ ...silent, uptimeSec: 14 }), use: "mirror" }, live).detail, /WayBeam display/);
  // Not connected at all, as on a locked tablet, or connected and silent.
  const locked = { ...silent, uptimeSec: 14, clientConnected: false };
  for (const numbers of [locked, { clientReporting: false }]) {
    const noClient = view({ stats: stats(numbers) }, live);
    assert.equal(noClient.stage, "no-picture");
    assert.equal(noClient.title, "The device is not showing the picture");
    assert.equal(noClient.detail, "Wake and unlock the device, then open the WayBeam app. If it is already open, stop and start again.");
  }
});

test("a start without a picture says what to check", () => {
  const starting = { streamState: "STARTING" };
  assert.equal(view({}, starting).title, "Starting…");
  assert.equal(view({}, starting).detail, "Waiting for the first picture. Wake and unlock the device if its screen is off.");
  const slow = view({ slowStart: true, startingBackend: "evdi" }, starting);
  assert.equal(slow.stage, "starting");
  assert.match(slow.detail, /Display settings.*smaller size/s);
  assert.doesNotMatch(view({ slowStart: true, startingBackend: "gnome", use: "mirror" }, starting).detail, /WayBeam display/);
  // The desktop's question can stay open as long as the person needs.
  assert.match(view({ slowStart: true, startingBackend: "wayland_portal" }, starting).detail, /which screen to share/);
});

test("a desktop without a screen sharing portal is told what to install", () => {
  const lastError = "stream start aborted (code=1): Error: A portal frontend implementing "
    + "`org.freedesktop.portal.ScreenCast` was not found";
  const failed = view({ stats: stats({ state: "IDLE", lastError }) });
  assert.match(failed.detail, /Install its xdg-desktop-portal package/);
});

test("a start that failed is not shown as ready", () => {
  const failed = view({ stats: stats({ state: "IDLE", lastError: "stream start aborted (code=1): Error: Screen sharing was cancelled." }) });
  assert.equal(failed.stage, "failed");
  assert.equal(failed.title, "It could not start");
  assert.equal(failed.detail, "Screen sharing was cancelled.");
  assert.equal(view({ stats: stats({ state: "IDLE", lastError: "" }) }).stage, "ready");
  const gaveUp = view(
    { stats: stats({ lastError: "gave up after 5 automatic restarts; stream exited with code=1: Error: no encoder" }) },
    { streamState: "ERROR" },
  );
  assert.equal(gaveUp.title, "The picture stopped");
  assert.equal(gaveUp.detail, "no encoder");
  // Only an exit code: nothing a person could act on.
  assert.match(view({ stats: stats({ lastError: "stream exited with code=1" }) }, { streamState: "ERROR" }).detail, /Start it again/);
});

test("the permission prompt is announced only when the desktop asks", () => {
  assert.match(view({ pending: "connect", startingBackend: "wayland_portal" }).detail, /asks which screen/);
  assert.doesNotMatch(view({ pending: "connect", startingBackend: "evdi" }).detail, /asks/);
});

test("the final start check covers every blocker", () => {
  const reason = (over = {}, deviceOver = {}) => connectBlockReason({
    device: device(deviceOver), backend: "evdi", busyActions: [], serviceActive: true, daemonVersion: "1", ...over,
  });
  assert.equal(reason(), "");
  assert.match(reason({ busyActions: ["tablet:install"] }), /busy/);
  assert.match(reason({ serviceActive: false }), /not running/);
  assert.match(reason({ daemonVersion: "" }), /not answering/);
  assert.match(reason({}, { apkInstalled: false }), /not installed/);
  assert.match(reason({}, { apkMatchesDaemon: false }), /needs an update/);
  for (const streamState of ["STREAMING", "STARTING", "RECONNECTING", "STOPPING"]) {
    assert.match(reason({}, { streamState }), /already in use/);
  }
  assert.match(reason({ backend: null }), /not available/);
});

test("only desktop screen sharing has to start one device at a time", () => {
  const input = { device: device(), busyActions: ["phone:connect"], serviceActive: true, daemonVersion: "1" };
  assert.equal(connectBlockReason({ ...input, backend: "evdi" }), "");
  assert.match(connectBlockReason({ ...input, backend: "wayland_portal" }), /other device/);
});

test("Wi-Fi connections and unready devices are explained", () => {
  assert.ok(isWirelessSerial("192.168.1.20:41234"));
  assert.ok(isWirelessSerial("adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp"));
  assert.ok(!isWirelessSerial("R58M12ABCDE"));
  assert.match(unreadyDeviceHint("unauthorized"), /tap Allow/);
  assert.match(unreadyDeviceHint("no permissions (user in plugdev group)"), /udev/);
  assert.match(unreadyDeviceHint("recovery"), /recovery/);
});

test("a running picture shows its size now, and says that GNOME's added display turns with the device", () => {
  const turned = stats({ size: "1600x2560" });
  const live = { streamState: "STREAMING" };
  const added = view({ stats: turned, use: "extend", startingBackend: "gnome" }, live).detail;
  assert.match(added, /^1600 × 2560, .*\n.*turns with the device$/);
  for (const over of [{ use: "mirror", startingBackend: "gnome" }, { use: "extend", startingBackend: "evdi" }]) {
    assert.doesNotMatch(view({ stats: turned, ...over }, live).detail, /turns/);
  }
});

test("a device without USB debugging is connected first and then behaves like any other", () => {
  const cable = (usbState, over = {}) => view({}, { serial: "usb:12345", usbState, ...over });
  assert.equal(cable("available").stage, "cable-connect");
  for (const state of ["asking", "no-app", "no-permission"]) assert.equal(cable(state).stage, "cable-wait", state);
  assert.equal(cable("ready").stage, "ready");
  // A stream that waits for the cable to come back still says so.
  assert.equal(cable("asking", { streamState: "RECONNECTING" }).title, "Reconnecting");
  assert.ok(connectBlockReason({
    device: device({ serial: "usb:12345", usbState: "available" }), backend: "evdi", busyActions: [],
    serviceActive: true, daemonVersion: "1",
  }));
  // Its serial ends in digits, as a Wi-Fi address does.
  assert.equal(isWirelessSerial("usb:12345"), false);
});
