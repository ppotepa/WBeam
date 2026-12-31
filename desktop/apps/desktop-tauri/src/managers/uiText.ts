import { say, t } from "../i18n";

// The daemon says which process ended and how, then the reason. Only the
// reason helps on a device card; the rest is in the log.
export function plainError(value: string): string {
  // The portal's library says it in words of its own.
  if (value.includes("org.freedesktop.portal.ScreenCast` was not found")) return t("error.noPortal");
  return say(value
    .replace(/^gave up after \d+ automatic restarts; /, "")
    .replace(/^stream (?:start aborted \(code=-?\d+\)|exited with code=-?\d+)(?:: |; |$)/, "")
    .replace(/^Error: /, "")
    .trim());
}

export function captureLabel(mode: string): string {
  if (mode === "gnome") return t("capture.gnome");
  if (mode === "kde") return t("capture.kde");
  if (mode === "wlroots") return t("capture.sway");
  if (mode === "evdi") return t("capture.evdi");
  if (mode === "wayland_portal") return t("capture.portal");
  return t("capture.none");
}

export function isSupportedCaptureMode(mode: string): boolean {
  return mode === "gnome" || mode === "kde" || mode === "wlroots" || mode === "evdi" || mode === "wayland_portal";
}
