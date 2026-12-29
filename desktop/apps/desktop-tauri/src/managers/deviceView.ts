import type { DeviceBasic, SessionUse, StreamStats } from "../types";
import type { SupportedCaptureBackend } from "./backendPolicy";
import { plainError } from "./uiText";

export type DeviceActionKind = "connect" | "disconnect" | "install";

export type DeviceStage =
  | "waiting-service"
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

const PORTAL_PROMPT = "Your desktop asks which screen to share. Confirm it in that window.";

export function isStreaming(state: string): boolean {
  return state === "STREAMING";
}

export function isSessionActive(state: string): boolean {
  return ["STREAMING", "STARTING", "CONNECTING", "RECONNECTING", "STOPPING"].includes(state);
}

function liveTitle(use: SessionUse | null | undefined): string {
  if (use === "extend") return "Extra display is on";
  if (use === "mirror") return "Mirroring a screen";
  return "Showing your screen";
}

function liveView(stats: StreamStats | null | undefined, use: SessionUse | null | undefined): DeviceView {
  if (!stats || (stats.uptimeSec < FIRST_PICTURE_GRACE_SEC && !stats.clientReporting)) {
    return { stage: "live", tone: "ok", title: "Connected", detail: "Waiting for the first picture." };
  }
  // Frames are only counted for a connected device.
  if (stats.clientConnected !== false && stats.framesSent === 0 && !(stats.presentFps > 0)) {
    return {
      stage: "no-picture",
      tone: "warn",
      title: "Connected, but there is no picture",
      detail: "Open Display settings on this computer and check that the WayBeam display is turned on.",
    };
  }
  if (!stats.clientReporting) {
    return {
      stage: "no-picture",
      tone: "warn",
      title: "The device is not showing the picture",
      detail: "Wake and unlock the device, then open the WayBeam app. If it is already open, stop and start again.",
    };
  }
  return { stage: "live", tone: "ok", title: liveTitle(use), detail: formatStreamStats(stats) };
}

export function formatStreamStats(stats: StreamStats): string {
  const parts: string[] = [];
  const size = /^(\d+)x(\d+)$/.exec(stats.size);
  if (size) parts.push(`${size[1]} × ${size[2]}`);
  // A still screen sends almost nothing. "0 fps" would read as a fault.
  parts.push(stats.presentFps >= 1 ? `${Math.round(stats.presentFps)} fps` : "screen is still");
  if (!stats.bitrateEstimated && stats.bitrateKbps >= 50) {
    parts.push(`${(stats.bitrateKbps / 1000).toFixed(1)} Mbps`);
  }
  if (stats.latencyMs !== null && stats.latencyMs > 0) parts.push(`${Math.round(stats.latencyMs)} ms delay`);
  return parts.join(", ");
}

// One place decides what a device card says. The card renders exactly one
// main action for each stage.
export function describeDevice(input: DeviceViewInput): DeviceView {
  const { device, pending } = input;
  if (pending === "install") {
    return {
      stage: "working", tone: "busy", title: "Installing the app",
      detail: "Keep the device unlocked. It may ask you to allow the installation.",
    };
  }
  if (pending === "connect") {
    return {
      stage: "working", tone: "busy", title: "Starting",
      detail: input.startingBackend === "wayland_portal" ? PORTAL_PROMPT : "Preparing the display.",
    };
  }
  if (pending === "disconnect") return { stage: "working", tone: "busy", title: "Stopping", detail: "" };

  if (!input.serviceActive) {
    return {
      stage: "waiting-service", tone: "neutral", title: "Waiting for the service",
      detail: "Turn it on above first.",
    };
  }

  switch (device.streamState) {
    case "STREAMING":
      return liveView(input.stats, input.use);
    case "STARTING":
    case "CONNECTING":
      if (input.slowStart && input.startingBackend !== "wayland_portal") {
        return {
          stage: "starting", tone: "warn", title: "Still no picture",
          detail: "Open Display settings on this computer and check that the WayBeam display is turned on. "
            + "If it is, cancel and choose a smaller size in Options.",
        };
      }
      return {
        stage: "starting", tone: "busy", title: "Starting",
        detail: input.startingBackend === "wayland_portal"
          ? PORTAL_PROMPT
          : "Waiting for the first picture. Wake and unlock the device if its screen is off.",
      };
    case "RECONNECTING":
      return { stage: "starting", tone: "busy", title: "Reconnecting", detail: "The connection dropped. Trying again." };
    case "STOPPING":
      return { stage: "working", tone: "busy", title: "Stopping", detail: "" };
    default:
      break;
  }

  if (!device.apkInstalled) {
    return {
      stage: "needs-app", tone: "warn", title: "The app is not on this device yet",
      detail: "WayBeam can install it for you.",
    };
  }
  if (!input.daemonVersion) {
    return {
      stage: "waiting-service", tone: "neutral", title: "The service is not answering",
      detail: "It may still be starting. If this stays, restart it in Settings.",
    };
  }
  if (!device.apkMatchesDaemon) {
    return {
      stage: "needs-update", tone: "warn", title: "The app needs an update",
      detail: `Device: ${device.apkVersion || "unknown"}. This computer: ${input.daemonVersion}.`,
    };
  }
  if (!input.backend) {
    return {
      stage: "no-capture", tone: "warn", title: "This computer can't create a display yet",
      detail: "Finish the setup above first.",
    };
  }
  const failure = plainError(input.stats?.lastError ?? "");
  if (device.streamState === "ERROR" || failure) {
    return {
      stage: "failed", tone: "bad",
      title: device.streamState === "ERROR" ? "The picture stopped" : "It could not start",
      detail: failure || "Start it again. If it keeps stopping, try a lower quality in Options.",
    };
  }
  return { stage: "ready", tone: "ok", title: "Ready", detail: "" };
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
  if (busyActions.some((entry) => entry.startsWith(`${device.serial}:`))) return "This device is already busy.";
  if (!input.serviceActive) return "The WayBeam service is not running.";
  if (!input.daemonVersion) return "The WayBeam service is not answering.";
  if (!device.apkInstalled) return "The WayBeam app is not installed on this device.";
  if (!device.apkMatchesDaemon) return "The app on the device needs an update first.";
  if (isSessionActive(device.streamState)) return "This device is already in use.";
  if (!backend) return "This way of showing the screen is not available on this computer.";
  if (backend === "wayland_portal"
    && busyActions.some((entry) => entry.endsWith(":connect") && !entry.startsWith(`${device.serial}:`))) {
    return "Finish starting the other device first.";
  }
  return "";
}

export function isWirelessSerial(serial: string): boolean {
  return /:\d+$/.test(serial) || serial.includes("._adb-tls-connect.");
}

export function unreadyDeviceHint(state: string): string {
  if (state === "unauthorized" || state === "authorizing") {
    return "Unlock the device and tap Allow in the USB debugging message.";
  }
  if (state === "offline") return "The device does not respond. Reconnect the cable or turn Wireless debugging off and on.";
  if (state.startsWith("no permissions")) {
    return "This computer has no permission to use the device. Install the Android udev rules, then reconnect it.";
  }
  return `The device is not ready (${state}).`;
}
