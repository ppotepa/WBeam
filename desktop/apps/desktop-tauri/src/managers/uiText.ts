// X11/Xorg are legacy implementation details, not supported product modes.
// Technical data stays intact for diagnostics, but the release UI never offers
// the legacy capture path or shows its identifiers.
export function safeUiText(
  value: string, legacyLabel = "Legacy capture is unsupported. Use EVDI or Wayland Portal.",
): string {
  return /x11|xorg|xrandr/i.test(value) ? legacyLabel : value;
}

// The daemon says which process ended and how, then the reason. Only the
// reason helps on a device card; the rest is in the log.
export function plainError(value: string): string {
  return value
    .replace(/^gave up after \d+ automatic restarts; /, "")
    .replace(/^stream (?:start aborted \(code=-?\d+\)|exited with code=-?\d+)(?:: |; |$)/, "")
    .replace(/^Error: /, "")
    .trim();
}

export function captureLabel(mode: string): string {
  if (mode === "evdi") return "Virtual display driver (EVDI)";
  if (mode === "wayland_portal") return "Desktop screen sharing (Wayland Portal)";
  return "none";
}

export function isSupportedCaptureMode(mode: string): boolean {
  return mode === "evdi" || mode === "wayland_portal";
}
