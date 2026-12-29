import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { isPairingCode, isWirelessAddress } = await loadModule("../src/managers/wirelessForm.ts");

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
