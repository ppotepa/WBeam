export type DeviceBasic = {
  /** The connection in use; a device can come back under another one. */
  serial: string;
  /** The device itself, for everything that is remembered about it. */
  deviceId: string;
  model: string;
  platform: string;
  osVersion: string;
  deviceClass: string;
  resolution: string;
  maxResolution: string;
  apiLevel: string;
  batteryPercent: string;
  batteryLevel: number | null;
  batteryCharging: boolean;
  apkInstalled: boolean;
  apkVersion: string;
  apkMatchesHost: boolean;
  apkMatchesDaemon: boolean;
  streamPort: number;
  streamState: string;
  // Set for a device on the cable without USB debugging (Android Open Accessory).
  usbState?: "available" | "asking" | "no-app" | "ready" | "no-permission" | null;
};

export type DevicesBasicResponse = {
  hostApkVersion: string;
  daemonApkVersion: string;
  devices: DeviceBasic[];
  unreadyDevices?: UnreadyDevice[];
  error: string | null;
};

// Seen by adb but not usable yet: "unauthorized", "offline", "no permissions"...
export type UnreadyDevice = { serial: string; state: string };

export type StreamStats = {
  state: string;
  presentFps: number;
  // Whether the app on the device is connected to the stream.
  clientConnected: boolean;
  clientReporting: boolean;
  framesSent: number;
  bitrateKbps: number;
  bitrateEstimated: boolean;
  latencyMs: number | null;
  size: string;
  encoder: string;
  backend: string;
  uptimeSec: number;
  lastError: string;
};

export type ServiceStatus = {
  available: boolean;
  installed: boolean;
  active: boolean;
  enabled: boolean;
  summary: string;
};

export type HostProbeBrief = {
  reachable: boolean;
  os: string;
  session: string;
  desktop: string;
  captureMode: string;
  supported: boolean;
  availableBackends: string[];
  evdiAvailable: boolean;
  // Whether desktop screen sharing can add a display. Missing or null: unknown.
  portalCanExtend?: boolean | null;
  // "setup": needs a permission first. Missing: not known.
  touch?: "ready" | "setup" | "unsupported";
  // The screens of this computer, where the desktop can mirror one by itself.
  monitors?: Monitor[];
};

export type Monitor = { connector: string; name: string; width: number; height: number; primary: boolean };

export type VirtualDoctor = {
  ok: boolean;
  message: string;
  actionable: boolean;
  hostBackend: string;
  resolver: string;
  missingDeps: string[];
  installHint: string;
};

export type VirtualDepsInstallStatus = {
  running: boolean;
  done: boolean;
  success: boolean;
  message: string;
  logs: string[];
};

export type ConnectEncoderMode = "h264" | "h265";

export type CaptureBackend = "auto" | "gnome" | "kde" | "wlroots" | "wayland_portal" | "evdi";

export type QualityMode = "adaptive" | "manual";

// What the device is used for. "extend" adds a display, "mirror" shows one
// that already exists.
export type SessionUse = "extend" | "mirror";

export type ConnectSessionConfig = {
  encoder?: ConnectEncoderMode;
  size?: string;
  runtimeProfile?: "adaptive" | "default";
  captureBackend?: CaptureBackend;
  manualFps?: number;
  manualBitrateKbps?: number;
  touch?: boolean;
  mainScreen?: boolean;
  // The screen to mirror; missing is the main one.
  monitor?: string;
  audio?: boolean;
  clipboard?: boolean;
};

// What adb finds on the local network.
export type WirelessService = { name: string; kind: "connect" | "pairing" | "legacy"; address: string };

// A pairing code to show: the device's answer carries the same name.
export type PairingQr = { name: string; password: string; size: number; path: string };

// Files on their way to one device, as the native side reports them.
export type Transfer = {
  running: boolean;
  name: string;
  percent: number | null;
  done: number;
  total: number;
  arrived: string[];
  error: string;
};

export type NewRelease = { version: string; fromPackages: boolean };
