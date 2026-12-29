import assert from "node:assert/strict";
import test from "node:test";
import { device } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const { HostApiManager } = await loadModule("../src/managers/hostApiManager.ts");

const DEVICE_TIMEOUT = "The device did not answer in time. Wake and unlock it, then try again.";
const SERVICE_TIMEOUT = "The background service did not answer in time. Open Settings and start it again.";
const DRIVER_TIMEOUT = "Checking the display driver took too long. Try again.";
const LIST_TIMEOUT = "Reading the device list took too long. It is tried again automatically.";
const TOUCH_TIMEOUT = "Changing the touch setting took too long. Try again.";
const UNREACHABLE = "The background service does not answer. Open Settings and start it.";

// Tauri rejects an invoke with the text the native side returns.
function nativeAnswers(error) {
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => { throw error; } } };
  return new HostApiManager();
}

const operations = [
  ["device", (api) => api.connectDevice(device(), "virtual_monitor"), DEVICE_TIMEOUT],
  ["service", (api) => api.getServiceStatus(), SERVICE_TIMEOUT],
  ["driver", (api) => api.getEvdiDepsDoctor(), DRIVER_TIMEOUT],
  ["list", (api) => api.getDevices(), LIST_TIMEOUT],
  ["reading saved profiles", (api) => api.listTrainedProfiles("evdi"), "Reading the saved profiles took too long. Try again."],
  ["touch", (api) => api.allowTouch(), TOUCH_TIMEOUT],
];

for (const [operation, call, expected] of operations) {
  test(`a timeout while ${operation} tells the user what to do`, async (t) => {
    t.mock.method(console, "warn", () => {});
    await assert.rejects(call(nativeAnswers("request timed out")), { message: expected });
  });
}

test("the word timeout matches in any case and the original text is logged", async (t) => {
  const warn = t.mock.method(console, "warn", () => {});
  await assert.rejects(nativeAnswers("Timeout reading state").getServiceStatus(), { message: SERVICE_TIMEOUT });
  assert.deepEqual(warn.mock.calls.map((call) => call.arguments[0]), ["Timeout reading state"]);
});

test("a missing background service is reported as unreachable", async (t) => {
  t.mock.method(console, "warn", () => {});
  const curl = "curl: (7) Failed to connect to 127.0.0.1 port 5001";
  await assert.rejects(nativeAnswers(curl).getDevices(), { message: UNREACHABLE });
});

test("other native errors reach the user unchanged", async () => {
  await assert.rejects(nativeAnswers("device unauthorized").getDevices(), { message: "device unauthorized" });
});

test("install, pair and connect use the device message only for the panel's own time limit", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(console, "warn", () => {});
  globalThis.window = { __TAURI_INTERNALS__: { invoke: () => new Promise(() => {}) } };
  const api = new HostApiManager();
  const failures = [
    assert.rejects(api.installApp(device()), { message: DEVICE_TIMEOUT }),
    assert.rejects(api.pairDevice("192.0.2.10:5555", "000000"), { message: DEVICE_TIMEOUT }),
    assert.rejects(api.connectWireless("192.0.2.10:5555"), { message: DEVICE_TIMEOUT }),
  ];
  t.mock.timers.tick(190_000);
  await Promise.all(failures);
});

test("install, pair and connect pass a native timeout text unchanged", async () => {
  const api = nativeAnswers("adb timeout while copying");
  const same = (err) => err === "adb timeout while copying";
  await assert.rejects(api.installApp(device()), same);
  await assert.rejects(api.pairDevice("192.0.2.10:5555", "000000"), same);
  await assert.rejects(api.connectWireless("192.0.2.10:5555"), same);
});

// Time limits: a call that never answers gives up exactly at its limit.
async function givesUpAt(t, call, limitMs, message) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(console, "warn", () => {});
  globalThis.window = { __TAURI_INTERNALS__: { invoke: () => new Promise(() => {}) } };
  let settled = false;
  const outcome = call(new HostApiManager()).finally(() => { settled = true; });
  const failure = assert.rejects(outcome, { message });
  t.mock.timers.tick(limitMs - 1);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false, "gave up before the limit");
  t.mock.timers.tick(1);
  await failure;
}

test("connecting a device waits 45 seconds before giving up", async (t) => {
  await givesUpAt(t, (api) => api.connectDevice(device(), "virtual_monitor"), 45_000, DEVICE_TIMEOUT);
});

test("a background service action waits 12 seconds before giving up", async (t) => {
  await givesUpAt(t, (api) => api.serviceAction("service_start"), 12_000, SERVICE_TIMEOUT);
});

test("a curl timeout from the background service is not blamed on the device", async (t) => {
  t.mock.method(console, "warn", () => {});
  const curl = "curl: (28) Operation timed out after 3001 milliseconds";
  await assert.rejects(nativeAnswers(curl).connectDevice(device(), "virtual_monitor"), { message: UNREACHABLE });
  await assert.rejects(nativeAnswers(curl).disconnectDevice(device()), { message: UNREACHABLE });
});
