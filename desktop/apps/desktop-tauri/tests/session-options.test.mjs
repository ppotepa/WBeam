import assert from "node:assert/strict";
import test from "node:test";
import { device, probe } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const {
  DEFAULT_SESSION_OPTIONS: defaults, buildSessionConfig, isDefaultOptions, landscapeSize, loadSessionOptions,
  resolveUseBackend, saveSessionOptions, sizeForPreset,
} = await loadModule("../src/managers/sessionOptions.ts");

function memory(initial) {
  let value = initial ?? null;
  return { getItem: () => value, setItem: (_key, next) => { value = next; } };
}

test("the default start sends the adaptive profile and no fixed limits", () => {
  for (const backend of ["evdi", "wayland_portal"]) {
    assert.deepEqual(buildSessionConfig("extend", defaults, device(), backend), {
      captureBackend: backend, encoder: "h264", runtimeProfile: "adaptive",
    });
  }
});

test("mirroring always sends the size of the device", () => {
  // Without it the daemon would use its small built-in size.
  assert.equal(buildSessionConfig("mirror", defaults, device(), "wayland_portal").size, "2560x1600");
});

test("a chosen size and fixed quality reach the request", () => {
  const options = { ...defaults, quality: "manual", fps: 90, mbps: 35, codec: "h265", sizeId: "1920x1080" };
  assert.deepEqual(buildSessionConfig("extend", options, device(), "evdi"), {
    captureBackend: "evdi", encoder: "h265", size: "1920x1080", manualFps: 90, manualBitrateKbps: 35000,
  });
  assert.equal(buildSessionConfig("extend", { ...defaults, sizeId: "1280x800" }, device(), "evdi").size, "1280x800");
});

test("a saved profile must still exist for the same capture method", () => {
  const options = { ...defaults, quality: "profile", profileKey: "p1" };
  const profile = { key: "p1", backend: "evdi", encoder: "h264" };
  assert.equal(buildSessionConfig("extend", options, device(), "evdi", [profile]).profileName, "p1");
  assert.throws(() => buildSessionConfig("extend", options, device(), "wayland_portal", [profile]), /no longer available/);
  assert.throws(() => buildSessionConfig("extend", options, device(), "evdi", []), /no longer available/);
});

test("mirroring never uses the driver that only adds displays", () => {
  assert.equal(resolveUseBackend("mirror", "evdi", probe()), "wayland_portal");
  assert.equal(resolveUseBackend("mirror", "auto", probe("evdi", ["evdi"])), null);
  assert.equal(resolveUseBackend("extend", "evdi", probe()), "evdi");
  assert.equal(resolveUseBackend("extend", "auto", probe("x11_gst", ["x11_gst"])), null);
});

test("a desktop that can't add a display extends with the driver", () => {
  const gnome43 = { portalCanExtend: false };
  const both = probe("wayland_portal", ["wayland_portal", "evdi"], gnome43);
  assert.equal(resolveUseBackend("extend", "auto", both), "evdi");
  assert.equal(resolveUseBackend("extend", "wayland_portal", both), null);
  assert.equal(resolveUseBackend("mirror", "auto", both), "wayland_portal");
  const portalOnly = probe("wayland_portal", ["wayland_portal"], gnome43);
  assert.equal(resolveUseBackend("extend", "auto", portalOnly), null);
  assert.equal(resolveUseBackend("mirror", "auto", portalOnly), "wayland_portal");
  // Not answered yet, or an older service: keep the desktop's default.
  for (const portalCanExtend of [true, null, undefined]) {
    assert.equal(resolveUseBackend("extend", "auto", probe(undefined, undefined, { portalCanExtend })), "wayland_portal");
  }
});

test("sizes are landscape, even and within limits", () => {
  assert.equal(landscapeSize("1600x2560"), "2560x1600");
  assert.equal(landscapeSize("1080x2401"), "2400x1080");
  assert.equal(landscapeSize("4000x8000"), "3840x2160");
  assert.equal(landscapeSize("unknown"), undefined);
  assert.equal(sizeForPreset(device({ maxResolution: "unknown" }), "device_max"), "2560x1600");
});

test("options are remembered per device", () => {
  const storage = memory();
  saveSessionOptions("tablet", { ...defaults, fps: 90 }, storage);
  saveSessionOptions("adb-X (2)._adb-tls-connect._tcp", { ...defaults, codec: "h265" }, storage);
  assert.equal(loadSessionOptions("tablet", storage).fps, 90);
  assert.equal(loadSessionOptions("adb-X (2)._adb-tls-connect._tcp", storage).codec, "h265");
  assert.ok(isDefaultOptions(loadSessionOptions("phone", storage)));
  assert.ok(isDefaultOptions(loadSessionOptions("constructor", storage)));
});

test("damaged or outdated saved options fall back field by field", () => {
  assert.deepEqual(loadSessionOptions("tablet", memory("{broken")), { ...defaults });
  assert.deepEqual(loadSessionOptions("tablet", memory("[1]")), { ...defaults });
  const raw = JSON.stringify({ tablet: { backend: "x11_gst", codec: "vp9", fps: 9999, mbps: "7", sizeId: "gone", quality: "manual" } });
  assert.deepEqual(loadSessionOptions("tablet", memory(raw)), { ...defaults, fps: 120, quality: "manual" });
  const blocked = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("denied"); } };
  assert.deepEqual(loadSessionOptions("tablet", blocked), { ...defaults });
  assert.doesNotThrow(() => saveSessionOptions("tablet", defaults, blocked));
});
