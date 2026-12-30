import type { CaptureBackend, HostProbeBrief } from "../types";

export type SupportedCaptureBackend = Exclude<CaptureBackend, "auto">;

export type ProbeCapabilities = Pick<
  HostProbeBrief, "reachable" | "supported" | "captureMode" | "availableBackends" | "portalCanExtend" | "touch"
>;

// `gnome` only adds displays, so "auto" here never picks it: a screen that
// exists is mirrored through the other two.
export function resolveSupportedBackend(
  requested: CaptureBackend | "",
  probe: ProbeCapabilities,
): SupportedCaptureBackend | null {
  if (!probe.reachable || !probe.supported) return null;

  const available = new Set(probe.availableBackends);
  if (requested === "gnome" || requested === "evdi" || requested === "wayland_portal") {
    return available.has(requested) ? requested : null;
  }
  if (requested !== "auto") return null;

  if (probe.captureMode === "wayland_portal" && available.has("wayland_portal")) {
    return "wayland_portal";
  }
  if (available.has("evdi")) return "evdi";
  if (available.has("wayland_portal")) return "wayland_portal";
  return null;
}

// Every desktop can share a screen it already has. Some, like GNOME 43, can't
// add a display that way, and then GNOME itself or the driver has to.
export function resolveExtendBackend(
  requested: CaptureBackend | "",
  probe: ProbeCapabilities,
): SupportedCaptureBackend | null {
  const gnome = requested === "auto" ? resolveSupportedBackend("gnome", probe) : null;
  const backend = gnome ?? resolveSupportedBackend(requested, probe);
  if (backend !== "wayland_portal" || probe.portalCanExtend === true) return backend;
  const driver = requested === "auto" ? resolveSupportedBackend("evdi", probe) : null;
  // A portal that has not answered yet may be stuck, so a ready driver goes first.
  return driver ?? (probe.portalCanExtend === false ? null : backend);
}

// The driver matters only where the desktop can't do everything by itself.
export function driverWanted(probe: ProbeCapabilities, deviceCount: number): boolean {
  if (!probe.reachable || !probe.supported || resolveSupportedBackend("gnome", probe)) return false;
  const touchNeedsIt = probe.touch !== undefined && probe.touch !== "unsupported";
  return probe.portalCanExtend !== true || touchNeedsIt || deviceCount > 1;
}
