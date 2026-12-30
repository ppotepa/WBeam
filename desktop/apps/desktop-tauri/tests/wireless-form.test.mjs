import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { createEmptySearchWatch, isPairingCode, isWirelessAddress } = await loadModule("../src/managers/wirelessForm.ts");

test("the address needs a host and a port", () => {
  assert.ok(isWirelessAddress(" 192.168.1.20:41234 "));
  assert.ok(isWirelessAddress("tablet.local:5555"));
  for (const bad of ["", "192.168.1.20", "192.168.1.20:", "192.168.1.20:0", "192.168.1.20:70000", "-s:5555", "a b:5555"]) {
    assert.ok(!isWirelessAddress(bad), bad);
  }
});

test("the pairing code has six digits", () => {
  assert.ok(isPairingCode(" 012345 "));
  for (const bad of ["", "12345", "1234567", "12345a"]) assert.ok(!isPairingCode(bad), bad);
});

test("typing an address is offered after ten seconds without a device, and only once", () => {
  const look = createEmptySearchWatch(0);
  assert.equal(look(0, 8_000), false);
  assert.equal(look(0, 10_000), true);
  // Closed by the user, it stays closed.
  assert.equal(look(0, 30_000), false);

  const withDevice = createEmptySearchWatch(0);
  assert.equal(withDevice(1, 9_000), false);
  assert.equal(withDevice(0, 12_000), false);
  assert.equal(withDevice(0, 19_000), true);
});
