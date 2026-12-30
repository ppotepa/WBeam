import assert from "node:assert/strict";
import test from "node:test";
import { device } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const { addressFor, forgetDevice, isConnected, isInUse, loadKnownDevices, rememberDevices } =
  await loadModule("../src/managers/wifiMemory.ts");

function memory() {
  let value = null;
  return { getItem: () => value, setItem: (_key, next) => { value = next; } };
}
const service = (name, address, kind = "connect") => ({ name, address, kind });
const wireless = device({ serial: "192.0.2.20:37123" });
const named = device({ serial: "adb-TESTPAD1-a._adb-tls-connect._tcp", deviceId: "other-id", model: "Other" });

test("a device connected over Wi-Fi is remembered until it is forgotten", () => {
  const storage = memory();
  rememberDevices([device({ serial: "TESTPAD1" })], storage);
  assert.deepEqual(loadKnownDevices(storage), []);
  rememberDevices([wireless, named], storage);
  rememberDevices([], storage);
  assert.deepEqual(loadKnownDevices(storage).map((item) => item.name), ["Tablet", "Other"]);
  forgetDevice("tablet-id", storage);
  assert.deepEqual(loadKnownDevices(storage).map((item) => item.name), ["Other"]);
});

test("a reconnect goes where the network shows the device now", () => {
  const [byAddress, byName] = rememberDevices([wireless, named], memory());
  assert.equal(addressFor(byAddress, [service("x", "192.0.2.20:40000")]), "192.0.2.20:40000");
  assert.equal(addressFor(byAddress, []), "192.0.2.20:37123");
  assert.equal(addressFor(byName, [service("adb-TESTPAD1-a", "192.0.2.21:40001")]), "192.0.2.21:40001");
  assert.equal(addressFor(byName, [service("adb-TESTPAD1-a", "192.0.2.21:40001", "pairing")]), null);
});

test("what is connected already is not offered again", () => {
  const [byAddress] = rememberDevices([wireless], memory());
  assert.equal(isConnected(byAddress, [wireless]), true);
  assert.equal(isConnected(byAddress, [device({ serial: "TESTPAD1" })]), false);
  assert.equal(isInUse(service("x", "192.0.2.20:37123"), [wireless]), true);
  assert.equal(isInUse(service("adb-TESTPAD1-a", "192.0.2.21:40001"), [named]), true);
  assert.equal(isInUse(service("adb-TESTPAD1-b", "192.0.2.22:40001"), [wireless, named]), false);
});
