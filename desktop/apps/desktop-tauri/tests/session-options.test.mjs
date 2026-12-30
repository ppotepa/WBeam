import assert from "node:assert/strict";
import test from "node:test";
import { device, probe } from "./fixtures.mjs";
import { loadModule } from "./load-module.mjs";

const {
  DEFAULT_SESSION_OPTIONS: defaults, buildSessionConfig, isDefaultOptions, landscapeSize, loadSessionOptions,
  resolveUseBackend, saveSessionOptions, sizeForPreset, startHint, startsByItself, touchProblem,
} = await loadModule("../src/managers/sessionOptions.ts");

function memory(initial) {
  let value = initial ?? null;
  return { getItem: () => value, setItem: (_key, next) => { value = next; } };
}

test("the default start sends the adaptive profile and no fixed limits", () => {
  const config = { encoder: "h264", runtimeProfile: "adaptive" };
  assert.deepEqual(buildSessionConfig("extend", defaults, device(), "evdi"), { ...config, captureBackend: "evdi", touch: true });
  assert.deepEqual(
    buildSessionConfig("extend", defaults, device(), "wayland_portal"), { ...config, captureBackend: "wayland_portal" },
  );
});

test("only an added display becomes the main screen, and only if wanted", () => {
  const main = (use, backend, over) => buildSessionConfig(use, { ...defaults, ...over }, device(), backend).mainScreen;
  assert.equal(main("extend", "evdi", {}), undefined);
  assert.equal(main("extend", "evdi", { mainScreen: true }), true);
  assert.equal(main("extend", "wayland_portal", { mainScreen: true }), undefined);
  assert.equal(main("mirror", "wayland_portal", { mainScreen: true }), undefined);
  assert.equal(loadSessionOptions("tablet", { getItem: () => '{"tablet":{"mainScreen":"yes"}}' }).mainScreen, false);
});

test("touch is asked for only where it can reach the right display, and only if wanted", () => {
  const touch = (use, backend, over) => buildSessionConfig(use, { ...defaults, ...over }, device(), backend).touch;
  assert.equal(touch("extend", "evdi", {}), true);
  assert.equal(touch("extend", "evdi", { touch: false }), undefined);
  assert.equal(touch("extend", "evdi", { quality: "manual" }), true);
  assert.equal(touch("extend", "wayland_portal", {}), undefined);
  assert.equal(touch("mirror", "wayland_portal", {}), true);
  assert.equal(touch("mirror", "wayland_portal", { touch: false }), undefined);
  // Options saved by an earlier version have no such field.
  assert.equal(loadSessionOptions("tablet", memory('{"tablet":{"fps":90}}')).touch, true);
  assert.equal(loadSessionOptions("tablet", memory('{"tablet":{"touch":false}}')).touch, false);
});

// Without touch and the main screen, only the way of extending counts.
const way = (backend) => ({ ...defaults, backend, touch: false });

test("mirroring always sends the size of the device", () => {
  // Without it the daemon would use its small built-in size.
  assert.equal(buildSessionConfig("mirror", defaults, device(), "wayland_portal").size, "2560x1600");
});

test("a chosen size and fixed quality reach the request", () => {
  const options = { ...defaults, quality: "manual", fps: 90, mbps: 35, codec: "h265", sizeId: "1920x1080" };
  assert.deepEqual(buildSessionConfig("extend", options, device(), "evdi"), {
    captureBackend: "evdi", runtimeProfile: "default", encoder: "h265", size: "1920x1080", manualFps: 90,
    manualBitrateKbps: 35000, touch: true,
  });
  assert.equal(buildSessionConfig("extend", { ...defaults, sizeId: "1280x800" }, device(), "evdi").size, "1280x800");
  // A rate chosen for H.264 is brought within what H.265 may use.
  const kbps = (codec) => buildSessionConfig("extend", { ...options, codec, mbps: 180 }, device(), "evdi").manualBitrateKbps;
  assert.equal(kbps("h264"), 180_000);
  assert.equal(kbps("h265"), 100_000);
});

test("fixed quality without a chosen rate takes one that suits the picture and the connection", () => {
  const kbps = (over, serial = "TESTPAD1") =>
    buildSessionConfig("extend", { ...defaults, quality: "manual", ...over }, device({ serial }), "evdi").manualBitrateKbps;
  // 2560x1600, 60 pictures: 49 Mbit/s for H.264, 32 for H.265.
  assert.equal(kbps({}), 49_000);
  assert.equal(kbps({ codec: "h265" }), 32_000);
  assert.equal(kbps({}, "192.168.1.20:41234"), 30_000);
  assert.equal(kbps({ sizeId: "1280x800", fps: 30 }), 12_000);
  assert.equal(kbps({ sizeId: "1280x800", fps: 30 }, "192.168.1.20:41234"), 8_000);
  assert.equal(kbps({ fps: 120 }), 60_000);
  // A rate that an earlier version saved along with automatic quality is not a choice.
  assert.equal(loadSessionOptions("tablet", memory('{"tablet":{"mbps":20}}')).mbps, 0);
  assert.equal(loadSessionOptions("tablet", memory('{"tablet":{"quality":"manual","mbps":20}}')).mbps, 20);
});

test("mirroring never uses the driver that only adds displays", () => {
  assert.equal(resolveUseBackend("mirror", way("evdi"), probe()), "wayland_portal");
  assert.equal(resolveUseBackend("mirror", way("auto"), probe("evdi", ["evdi"])), null);
  assert.equal(resolveUseBackend("extend", way("evdi"), probe()), "evdi");
  assert.equal(resolveUseBackend("extend", way("auto"), probe("other", ["other"])), null);
});

test("a desktop that can't add a display extends with the driver", () => {
  const gnome43 = { portalCanExtend: false };
  const both = probe("wayland_portal", ["wayland_portal", "evdi"], gnome43);
  assert.equal(resolveUseBackend("extend", way("auto"), both), "evdi");
  // A saved way that can't add a display here counts as Automatic.
  assert.equal(resolveUseBackend("extend", way("wayland_portal"), both), "evdi");
  assert.equal(resolveUseBackend("mirror", way("auto"), both), "wayland_portal");
  const portalOnly = probe("wayland_portal", ["wayland_portal"], gnome43);
  assert.equal(resolveUseBackend("extend", way("auto"), portalOnly), null);
  assert.equal(resolveUseBackend("mirror", way("auto"), portalOnly), "wayland_portal");
  // No answer: a ready driver goes before a portal that may be stuck.
  assert.equal(resolveUseBackend("extend", way("auto"), probe(undefined, undefined, { portalCanExtend: true })), "wayland_portal");
  for (const portalCanExtend of [null, undefined]) {
    assert.equal(resolveUseBackend("extend", way("auto"), probe(undefined, undefined, { portalCanExtend })), "evdi");
    assert.equal(resolveUseBackend("extend", way("auto"), probe(undefined, ["wayland_portal"], { portalCanExtend })), "wayland_portal");
    assert.equal(resolveUseBackend("extend", way("wayland_portal"), probe(undefined, undefined, { portalCanExtend })), "wayland_portal");
  }
});

test("touch and the main screen take the driver when the choice is automatic", () => {
  const newGnome = (touch) => probe("wayland_portal", ["wayland_portal", "evdi"], { portalCanExtend: true, touch });
  const extend = (over, touch) => resolveUseBackend("extend", { ...defaults, ...over }, newGnome(touch));
  assert.equal(extend({}, "ready"), "evdi");
  assert.equal(extend({ touch: false }, "ready"), "wayland_portal");
  assert.equal(extend({}, "setup"), "wayland_portal");
  assert.equal(extend({ mainScreen: true }, "setup"), "evdi");
  assert.equal(extend({ mainScreen: true }, "unsupported"), "wayland_portal");
  assert.equal(extend({ backend: "wayland_portal" }, "ready"), "wayland_portal");
  const noDriver = probe("wayland_portal", ["wayland_portal"], { portalCanExtend: true, touch: "ready" });
  assert.equal(resolveUseBackend("extend", defaults, noDriver), "wayland_portal");
});

test("GNOME's own display adds the screen, with touch and as main screen, without the driver", () => {
  const gnome = probe("wayland_portal", ["gnome", "wayland_portal", "evdi"], { portalCanExtend: true, touch: "setup" });
  assert.equal(resolveUseBackend("extend", defaults, gnome), "gnome");
  assert.equal(resolveUseBackend("extend", way("evdi"), gnome), "evdi");
  assert.equal(resolveUseBackend("mirror", defaults, gnome), "gnome");
  const config = buildSessionConfig("extend", { ...defaults, mainScreen: true }, device(), "gnome");
  assert.equal(config.touch, true);
  assert.equal(config.mainScreen, true);
  const testpad = device({ serial: "TESTPAD1", apiLevel: 34 });
  assert.equal(touchProblem(testpad, gnome, "gnome"), "");
  assert.match(touchProblem(testpad, gnome, "wayland_portal"), /permission/);
  assert.match(startHint(testpad, defaults, "gnome", gnome), /^Touching the device controls this computer\.$/);
});

test("the reason why touch can't work is named", () => {
  const ready = probe(undefined, undefined, { touch: "ready" });
  const problem = (over, host = ready) => touchProblem({ ...device(), serial: "TESTPAD1", apiLevel: 34, ...over }, host, "evdi");
  assert.equal(problem({}), "");
  assert.match(problem({ apiLevel: 23 }), /Android 7/);
  assert.match(problem({ serial: "192.168.1.20:5555" }), /not encrypted/);
  assert.match(problem({}, probe(undefined, undefined, { touch: "setup" })), /permission/);
  assert.match(problem({}, probe(undefined, undefined, { touch: "unsupported" })), /GNOME/);
});

test("the hint under the buttons says what a start will do", () => {
  const ready = probe(undefined, undefined, { touch: "ready" });
  const hint = (backend, over = {}) => startHint(device({ serial: "TESTPAD1" }), { ...defaults, ...over }, backend, ready);
  assert.match(hint("evdi"), /Touching the device controls/);
  assert.match(hint("wayland_portal"), /asks for permission.*When you mirror/);
  assert.equal(hint("evdi", { touch: false }), "");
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
  const raw = JSON.stringify({ tablet: { backend: "other", codec: "vp9", fps: 9999, mbps: "7", sizeId: "gone", quality: "manual" } });
  assert.deepEqual(loadSessionOptions("tablet", memory(raw)), { ...defaults, fps: 120, quality: "manual" });
  // Choices that are gone fall back to Automatic.
  const removed = JSON.stringify({ tablet: { quality: "profile", profileKey: "p1", codec: "rawpng" } });
  assert.deepEqual(loadSessionOptions("tablet", memory(removed)), { ...defaults });
  const blocked = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("denied"); } };
  assert.deepEqual(loadSessionOptions("tablet", blocked), { ...defaults });
  assert.doesNotThrow(() => saveSessionOptions("tablet", defaults, blocked));
});

test("KDE's own display takes touches without driver or permission, and can be the main screen", () => {
  const kde = probe("wayland_portal", ["kde", "wayland_portal", "evdi"], { desktop: "kde", touch: "unsupported" });
  const wanted = { ...defaults, mainScreen: true };
  assert.equal(resolveUseBackend("extend", wanted, kde), "kde");
  assert.equal(touchProblem(device(), kde, "kde"), "");
  const config = buildSessionConfig("extend", wanted, device(), "kde");
  assert.equal(config.touch, true);
  assert.equal(config.mainScreen, true);
});

test("Sway adds its own display with touch, and mirroring goes through screen sharing", () => {
  const sway = probe("wayland_portal", ["wlroots", "wayland_portal"], { desktop: "sway", touch: "unsupported" });
  const wanted = { ...defaults, mainScreen: true };
  assert.equal(resolveUseBackend("extend", wanted, sway), "wlroots");
  assert.equal(touchProblem(device(), sway, "wlroots"), "");
  assert.equal(buildSessionConfig("extend", wanted, device(), "wlroots").touch, true);
  assert.equal(resolveUseBackend("mirror", wanted, sway), "wayland_portal");
});

test("KDE mirrors the chosen screen at once, and so can start by itself", () => {
  const kde = probe("wayland_portal", ["kde", "wayland_portal"], { desktop: "kde", touch: "unsupported" });
  const wanted = { ...defaults, lastUse: "mirror", autoStart: true, monitor: "HDMI-A-1" };
  assert.equal(resolveUseBackend("mirror", wanted, kde), "kde");
  assert.ok(startsByItself(wanted, kde));
  const screens = [{ connector: "HDMI-A-1", name: "TV", width: 1920, height: 1080, primary: false }];
  assert.equal(buildSessionConfig("mirror", wanted, device(), "kde", screens).monitor, "HDMI-A-1");
});

test("GNOME mirrors the chosen screen at once, with touch and without permission or driver", () => {
  const gnome = probe("wayland_portal", ["gnome", "wayland_portal"], { touch: "setup" });
  const wanted = { ...defaults, lastUse: "mirror", autoStart: true, monitor: "HDMI-1" };
  assert.equal(resolveUseBackend("mirror", wanted, gnome), "gnome");
  assert.ok(startsByItself(wanted, gnome));
  const screens = [{ connector: "HDMI-1", name: "TV", width: 1920, height: 1080, primary: false }];
  const config = buildSessionConfig("mirror", wanted, device(), "gnome", screens);
  assert.equal(config.monitor, "HDMI-1");
  assert.equal(config.touch, true);
  // A screen that was unplugged gives way to the main one.
  assert.equal(buildSessionConfig("mirror", wanted, device(), "gnome", []).monitor, undefined);

  // Elsewhere the desktop asks which screen, so only extending starts by itself.
  const portal = probe("wayland_portal", ["wayland_portal"]);
  assert.equal(resolveUseBackend("mirror", wanted, portal), "wayland_portal");
  assert.ok(!startsByItself(wanted, portal));
});

test("sound and the shared clipboard go with a start only when the user turned them on", () => {
  const plain = buildSessionConfig("extend", defaults, device(), "evdi");
  assert.ok(!plain.audio && !plain.clipboard);
  const both = buildSessionConfig("mirror", { ...defaults, audio: true, clipboard: true }, device(), "wayland_portal");
  assert.ok(both.audio && both.clipboard);
  // Over Wi-Fi without encryption the key could be read, so the clipboard stays here.
  const open = device({ serial: "192.168.1.20:5555" });
  assert.ok(!buildSessionConfig("mirror", { ...defaults, clipboard: true }, open, "wayland_portal").clipboard);
});
