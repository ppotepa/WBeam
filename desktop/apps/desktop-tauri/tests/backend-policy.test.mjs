import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const source = readFileSync(new URL("../src/managers/backendPolicy.ts", import.meta.url), "utf8");
const output = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2020 },
}).outputText;
const { driverWanted, resolveExtendBackend, resolveSupportedBackend } = await import(`data:text/javascript;base64,${Buffer.from(output).toString("base64")}`);
const probe = (captureMode, availableBackends, supported = true) => ({
  reachable: true, supported, captureMode, availableBackends,
});
test("explicit EVDI is valid even with a Portal default", () => {
  assert.equal(resolveSupportedBackend("evdi", probe("wayland_portal", ["wayland_portal", "evdi"])), "evdi");
});
test("auto picks a supported backend, never an unknown one", () => {
  assert.equal(resolveSupportedBackend("auto", probe("other", ["other", "evdi"])), "evdi");
  assert.equal(resolveSupportedBackend("auto", probe("other", ["other"])), null);
  assert.equal(resolveSupportedBackend("other", probe("other", ["other", "evdi"])), null);
});
test("invalid or unavailable explicit selections are blocked", () => {
  assert.equal(resolveSupportedBackend("evdi", probe("wayland_portal", ["wayland_portal"])), null);
  assert.equal(resolveSupportedBackend("", probe("wayland_portal", ["wayland_portal"])), null);
  assert.equal(resolveSupportedBackend("auto", probe("wayland_portal", ["wayland_portal"])), "wayland_portal");
});
test("host is unreachable or unsupported", () => {
  assert.equal(resolveSupportedBackend("auto", { ...probe("evdi", ["evdi"]), reachable: false }), null);
  assert.equal(resolveSupportedBackend("auto", probe("evdi", ["evdi"], false)), null);
});
test("the driver is offered only where the desktop needs it", () => {
  const desktop = (over, backends = ["wayland_portal"]) => ({ ...probe("wayland_portal", backends), ...over });
  const kde = { portalCanExtend: true, touch: "unsupported" };
  assert.equal(driverWanted(desktop(kde), 1), false);
  assert.equal(driverWanted(desktop(kde), 2), true);
  assert.equal(driverWanted(desktop({ portalCanExtend: false, touch: "unsupported" }), 1), true);
  assert.equal(driverWanted(desktop({ portalCanExtend: true, touch: "setup" }), 1), true);
  assert.equal(driverWanted(desktop({ portalCanExtend: false, touch: "setup" }, ["gnome", "wayland_portal"]), 3), false);
  assert.equal(driverWanted({ ...desktop(kde), reachable: false }, 2), false);
});

test("on KDE with its own display, extending uses it and the driver is not offered", () => {
  const kde = { ...probe("wayland_portal", ["kde", "wayland_portal", "evdi"]), portalCanExtend: true, touch: "unsupported" };
  assert.equal(resolveExtendBackend("auto", kde), "kde");
  assert.equal(resolveExtendBackend("auto", probe("wayland_portal", ["gnome", "kde"])), "gnome");
  // A screen that exists is still mirrored through the desktop's screen sharing.
  assert.equal(resolveSupportedBackend("auto", kde), "wayland_portal");
  assert.equal(driverWanted(kde, 2), false);
});
