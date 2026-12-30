import { language, t, type Key } from "../i18n";
import type { DeviceBasic, SessionUse, StreamStats } from "../types";
import type { SupportedCaptureBackend } from "./backendPolicy";
import { plainError } from "./uiText";

export type DeviceActionKind = "connect" | "disconnect" | "install" | "usb";

export type DeviceStage =
  | "waiting-service"
  | "cable-connect"
  | "cable-wait"
  | "needs-app"
  | "needs-update"
  | "no-capture"
  | "ready"
  | "working"
  | "starting"
  | "live"
  | "no-picture"
  | "failed";

export type DeviceView = {
  stage: DeviceStage;
  tone: "neutral" | "ok" | "warn" | "bad" | "busy";
  title: string;
  detail: string;
};

export type DeviceViewInput = {
  device: DeviceBasic;
  serviceActive: boolean;
  daemonVersion: string;
  backend: SupportedCaptureBackend | null;
  // Capture method of the start in progress; decides whether the desktop asks
  // for permission.
  startingBackend?: SupportedCaptureBackend | null;
  // The device has been starting for longer than a start normally takes.
  slowStart?: boolean;
  // Unknown when the session was started somewhere else.
  use?: SessionUse | null;
  pending?: DeviceActionKind | null;
  stats?: StreamStats | null;
};

// A fresh stream needs a moment before silence means anything.
export const FIRST_PICTURE_GRACE_SEC = 10;

export function isStreaming(state: string): boolean {
  return state === "STREAMING";
}

export function isSessionActive(state: string): boolean {
  return ["STREAMING", "STARTING", "CONNECTING", "RECONNECTING", "STOPPING"].includes(state);
}

// A device on the cable without USB debugging can be on Wi-Fi at the same time:
// its USB serial number is the one that adb reads from it. Both cards stay, as
// each does something that the other can't.
export function otherWay(device: DeviceBasic, devices: readonly DeviceBasic[]): DeviceBasic | undefined {
  const joined = (cable: DeviceBasic, other: DeviceBasic) =>
    cable.serial.startsWith("usb:") && !other.usbState && other.deviceId.startsWith(`${cable.serial.slice(4)}/`);
  return devices.find((other) => joined(device, other) || joined(other, device));
}

function liveTitle(use: SessionUse | null | undefined): string {
  if (use === "extend") return t("state.liveExtend");
  if (use === "mirror") return t("state.liveMirror");
  return t("state.live");
}

function view(stage: DeviceStage, tone: DeviceView["tone"], title: Key, detail = ""): DeviceView {
  return { stage, tone, title: t(title), detail };
}

function liveView(
  stats: StreamStats | null | undefined, use: SessionUse | null | undefined,
  backend: SupportedCaptureBackend | null | undefined,
): DeviceView {
  if (!stats || (stats.uptimeSec < FIRST_PICTURE_GRACE_SEC && !stats.clientReporting)) {
    return view("live", "ok", "state.connected", t("state.firstPicture"));
  }
  // Frames are only counted for a connected device.
  if (stats.clientConnected !== false && stats.framesSent === 0 && !(stats.presentFps > 0)) {
    return view("no-picture", "warn", "state.noFrames", t(use === "mirror" ? "state.checkMirrored" : "state.checkDisplays"));
  }
  if (!stats.clientReporting) return view("no-picture", "warn", "state.notShown", t("state.notShownDetail"));
  // Only a display that GNOME or KDE added itself takes the device's new shape when it turns.
  const turns = use === "extend" && (backend === "gnome" || backend === "kde") ? t("state.turns") : "";
  // A line of its own, or it breaks in the middle of the numbers' line.
  const detail = [formatStreamStats(stats), turns].filter(Boolean).join("\n");
  return { stage: "live", tone: "ok", title: liveTitle(use), detail };
}

export function formatStreamStats(stats: StreamStats): string {
  const parts: string[] = [];
  const size = /^(\d+)x(\d+)$/.exec(stats.size);
  if (size) parts.push(`${size[1]} × ${size[2]}`);
  // A still screen sends almost nothing. "0 fps" would read as a fault.
  parts.push(stats.presentFps >= 1 ? `${Math.round(stats.presentFps)} fps` : t("stats.still"));
  if (!stats.bitrateEstimated && stats.bitrateKbps >= 50) {
    const rate = (stats.bitrateKbps / 1000).toLocaleString(language(), { minimumFractionDigits: 1, maximumFractionDigits: 1 });
    parts.push(`${rate} Mbit/s`);
  }
  if (stats.latencyMs !== null && stats.latencyMs > 0) parts.push(t("stats.delay", { ms: Math.round(stats.latencyMs) }));
  return parts.join(", ");
}

// Without USB debugging the cable is switched over first. Then the card is like any other.
function cableView(state: DeviceBasic["usbState"]): DeviceView | null {
  if (state === "available") {
    return view("cable-connect", "neutral", "state.cableAvailable", t("state.cableAvailableDetail"));
  }
  if (state === "asking") return view("cable-wait", "busy", "state.cableAsking", t("state.cableAskingDetail"));
  if (state === "no-app") return view("cable-wait", "warn", "state.cableNoApp", t("state.cableNoAppDetail"));
  if (state === "no-permission") {
    return view("cable-wait", "warn", "state.cableNoPermission", t("state.cableNoPermissionDetail"));
  }
  return null;
}

// One place decides what a device card says. The card renders exactly one
// main action for each stage.
export function describeDevice(input: DeviceViewInput): DeviceView {
  const { device, pending } = input;
  if (pending === "install") return view("working", "busy", "state.installing", t("state.installingDetail"));
  if (pending === "connect") {
    const detail = input.startingBackend === "wayland_portal" ? t("state.portalPrompt") : t("state.preparing");
    return view("working", "busy", "state.starting", detail);
  }
  if (pending === "disconnect") return view("working", "busy", "state.stopping");
  if (pending === "usb") return view("working", "busy", "state.switching", t("state.cableAskingDetail"));

  if (!input.serviceActive) return view("waiting-service", "neutral", "state.waitService", t("state.waitServiceDetail"));

  switch (device.streamState) {
    case "STREAMING":
      return liveView(input.stats, input.use, input.startingBackend);
    case "STARTING":
    case "CONNECTING":
      if (input.slowStart && input.startingBackend !== "wayland_portal") {
        // Mirroring makes no display of its own to look for.
        const check = input.use === "mirror" ? "state.stillNoPictureMirrored" : "state.stillNoPictureDetail";
        return view("starting", "warn", "state.stillNoPicture", t(check));
      }
      return view("starting", "busy", "state.starting",
        input.startingBackend === "wayland_portal" ? t("state.portalPrompt") : t("state.wakeDevice"));
    case "RECONNECTING":
      return view("starting", "busy", "state.reconnecting", t("state.reconnectingDetail"));
    case "STOPPING":
      return view("working", "busy", "state.stopping");
    default:
      break;
  }

  const cable = cableView(device.usbState);
  if (cable) return cable;
  // Both starts put the app in order first, so neither is a fault.
  if (!device.apkInstalled) return view("needs-app", "neutral", "state.needsApp", t("state.needsAppDetail"));
  if (!input.daemonVersion) return view("waiting-service", "neutral", "state.serviceSilent", t("state.serviceSilentDetail"));
  if (!device.apkMatchesDaemon) {
    return view("needs-update", "neutral", "state.needsUpdate", t("state.needsUpdateDetail"));
  }
  if (!input.backend) return view("no-capture", "warn", "state.noCapture", t("state.noCaptureDetail"));
  const failure = plainError(input.stats?.lastError ?? "");
  if (device.streamState === "ERROR" || failure) {
    return view("failed", "bad", device.streamState === "ERROR" ? "state.stopped" : "state.failed",
      failure || t("state.failedDetail"));
  }
  return view("ready", "ok", "state.ready");
}

export type ConnectBlockInput = {
  device: DeviceBasic;
  backend: SupportedCaptureBackend | null;
  // Entries look like "<serial>:<action>".
  busyActions: readonly string[];
  serviceActive: boolean;
  daemonVersion: string;
};

// The last check before a start request. The card hides the start buttons in
// these cases, but the state can change between drawing and clicking.
export function connectBlockReason(input: ConnectBlockInput): string {
  const { device, backend, busyActions } = input;
  if (busyActions.some((entry) => entry.startsWith(`${device.serial}:`))) return t("block.busy");
  if (!input.serviceActive) return t("block.serviceOff");
  if (!input.daemonVersion) return t("block.serviceSilent");
  if (device.usbState && device.usbState !== "ready") return t("block.cableNotReady");
  if (!device.apkInstalled) return t("block.noApp");
  if (!device.apkMatchesDaemon) return t("block.oldApp");
  if (isSessionActive(device.streamState)) return t("block.inUse");
  if (!backend) return t("block.noBackend");
  if (backend === "wayland_portal"
    && busyActions.some((entry) => entry.endsWith(":connect") && !entry.startsWith(`${device.serial}:`))) {
    return t("block.otherStarting");
  }
  return "";
}

export function isWirelessSerial(serial: string): boolean {
  // "usb:..." names a cable without USB debugging, also when it ends in digits.
  return !serial.startsWith("usb:") && (/:\d+$/.test(serial) || serial.includes("._adb-tls-connect."));
}

export function unreadyDeviceHint(state: string): string {
  if (state === "unauthorized" || state === "authorizing") return t("unready.unauthorized");
  if (state === "offline") return t("unready.offline");
  if (state.startsWith("no permissions")) return t("unready.noPermissions");
  return t("unready.other", { state });
}
