import type { CaptureBackend, HostProbeBrief } from "../types";

export type SupportedCaptureBackend = Exclude<CaptureBackend, "auto">;

export type ProbeCapabilities = Pick<
  HostProbeBrief, "reachable" | "supported" | "captureMode" | "availableBackends" | "portalCanExtend" | "touch"
>;

// The desktop's own ways (`gnome`, `kde`, `wlroots`) are never picked by "auto"
// here: this answers for the portal and the driver.
export function resolveSupportedBackend(
  requested: CaptureBackend | "",
  probe: ProbeCapabilities,
): SupportedCaptureBackend | null {
  if (!probe.reachable || !probe.supported) return null;

  const available = new Set(probe.availableBackends);
  if (["gnome", "kde", "wlroots", "evdi", "wayland_portal"].includes(requested)) {
    return available.has(requested) ? requested as SupportedCaptureBackend : null;
  }
  if (requested !== "auto") return null;

  if (probe.captureMode === "wayland_portal" && available.has("wayland_portal")) {
    return "wayland_portal";
  }
  if (available.has("evdi")) return "evdi";
  if (available.has("wayland_portal")) return "wayland_portal";
  return null;
}

// GNOME and KDE add a display and show an existing one by themselves.
function ownMirror(probe: ProbeCapabilities): SupportedCaptureBackend | null {
  return resolveSupportedBackend("gnome", probe) ?? resolveSupportedBackend("kde", probe);
}

// The desktop's own way of adding a display: no driver, permission or question.
export function ownBackend(probe: ProbeCapabilities): SupportedCaptureBackend | null {
  return ownMirror(probe) ?? resolveSupportedBackend("wlroots", probe);
}

// What shows a screen that exists. GNOME and KDE do it themselves; elsewhere
// the desktop's screen sharing asks the user which one.
export function mirrorBackend(probe: ProbeCapabilities): SupportedCaptureBackend | null {
  return ownMirror(probe) ?? resolveSupportedBackend("wayland_portal", probe);
}

// Mirroring without a question can also start by itself.
export function mirrorsSilently(probe: ProbeCapabilities): boolean {
  return ownMirror(probe) !== null;
}

// Every desktop can share a screen it already has. Some, like GNOME 43, can't
// add a display that way, and then the desktop itself or the driver has to.
export function resolveExtendBackend(
  requested: CaptureBackend | "",
  probe: ProbeCapabilities,
): SupportedCaptureBackend | null {
  const own = requested === "auto" ? ownBackend(probe) : null;
  const backend = own ?? resolveSupportedBackend(requested, probe);
  if (backend !== "wayland_portal" || probe.portalCanExtend === true) return backend;
  const driver = requested === "auto" ? resolveSupportedBackend("evdi", probe) : null;
  // A portal that has not answered yet may be stuck, so a ready driver goes first.
  return driver ?? (probe.portalCanExtend === false ? null : backend);
}

// The driver matters only where the desktop can't do everything by itself.
export function driverWanted(probe: ProbeCapabilities, deviceCount: number): boolean {
  if (!probe.reachable || !probe.supported || ownBackend(probe)) return false;
  const touchNeedsIt = probe.touch !== undefined && probe.touch !== "unsupported";
  return probe.portalCanExtend !== true || touchNeedsIt || deviceCount > 1;
}
