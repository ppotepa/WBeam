import assert from "node:assert/strict";
import test from "node:test";
import { device, probe } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const { createStreamWatch } = await loadModule("../src/managers/streamWatch.ts");
const { startsByItself } = await loadModule("../src/managers/sessionOptions.ts");

const idle = device({ serial: "TESTPAD1" });
const live = { ...idle, streamState: "STREAMING" };
const yes = () => true;

function watcher() {
  const watch = createStreamWatch();
  const look = (devices, wanted = yes, ready = yes) => watch.look(devices, wanted, ready);
  return { watch, look, starts: (devices, ...rest) => look(devices, ...rest).start !== undefined };
}

test("a device starts by itself once, and again after it was away", () => {
  const { starts } = watcher();
  assert.equal(starts([idle]), true);
  assert.equal(starts([idle]), false);
  assert.equal(starts([]), false);
  assert.equal(starts([idle]), true);
});

test("it waits until the device can start, and starts one at a time", () => {
  const { look, starts } = watcher();
  assert.equal(starts([idle], yes, () => false), false);
  assert.equal(starts([idle], () => false), false);
  const second = device({ serial: "TESTPAD2", deviceId: "second" });
  assert.equal(look([idle, second]).start, idle);
  assert.equal(look([idle, second]).start, second);
});

test("a stop by the user is not undone until the device was away", () => {
  const { watch, look, starts } = watcher();
  look([live]);
  watch.stopped(live.deviceId);
  // The list may still show the picture while it goes down.
  assert.deepEqual(look([live]).ended, []);
  assert.deepEqual(look([idle]).ended, []);
  assert.equal(starts([idle]), false);
  look([]);
  assert.equal(starts([idle]), true);
});

test("a picture that ends by itself is named once and not started again", () => {
  const { look } = watcher();
  look([live]);
  const after = look([idle]);
  assert.deepEqual([after.ended, after.start], [["Tablet"], undefined]);
  assert.deepEqual(look([idle]).ended, []);
});

test("a pulled cable is not reported, a lost Wi-Fi connection is", () => {
  const cable = watcher();
  cable.look([live]);
  assert.deepEqual(cable.look([]).ended, []);
  const wifi = watcher();
  wifi.look([{ ...live, serial: "192.168.1.20:41234" }]);
  assert.deepEqual(wifi.look([]).ended, ["Tablet"]);
});

test("a device with the app gets its ports once each time it appears", () => {
  const { look } = watcher();
  const ports = (devices, ...rest) => look(devices, ...rest).prepare.length;
  const no = () => false;
  assert.equal(ports([{ ...idle, apkInstalled: false }], no), 0);
  assert.equal(ports([idle], no), 1);
  assert.equal(ports([idle], no), 0);
  ports([], no);
  assert.equal(ports([idle], no), 1);
  // A start, and a running picture, have their ports already.
  ports([], no);
  assert.equal(ports([idle]), 0);
  ports([], no);
  assert.equal(ports([live], no), 0);
});

test("a device that comes back over another connection gets its ports there too", () => {
  const { look } = watcher();
  const no = () => false;
  look([idle], no);
  // The cable is pulled and the same device goes on over Wi-Fi.
  const [again] = look([{ ...idle, serial: "192.168.1.20:41234" }], no).prepare;
  assert.equal(again?.serial, "192.168.1.20:41234");
});

test("a device starts by itself only if asked to, and mirrors only where the desktop does not ask", () => {
  const portal = probe("wayland_portal", ["wayland_portal"]);
  assert.equal(startsByItself({ autoStart: true, lastUse: "extend" }, portal), true);
  assert.equal(startsByItself({ autoStart: true, lastUse: "mirror" }, portal), false);
  assert.equal(startsByItself({ autoStart: false, lastUse: "extend" }, portal), false);
});

test("a device without USB debugging that starts by itself is switched over once, then started", () => {
  const { look } = watcher();
  const cable = (usbState) => ({ ...idle, serial: "usb:TESTPAD1", usbState });
  const ready = (device) => device.usbState === "ready";
  const first = look([cable("available")], yes, ready);
  assert.equal(first.connect.length, 1);
  assert.equal(first.start, undefined);
  assert.deepEqual(first.prepare, []);
  // Not asked again while it stays, for example after a refused question.
  assert.equal(look([cable("available")], yes, ready).connect.length, 0);
  assert.equal(look([cable("ready")], yes, ready).start?.serial, "usb:TESTPAD1");
  look([], yes, ready);
  assert.equal(look([cable("available")], yes, ready).connect.length, 1);
  assert.equal(watcher().look([cable("available")], () => false, ready).connect.length, 0);
});
