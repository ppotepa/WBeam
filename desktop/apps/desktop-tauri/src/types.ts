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
};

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

export type ConnectEncoderMode = "h264" | "h265" | "rawpng";

export type CaptureBackend = "auto" | "wayland_portal" | "evdi";

export type QualityMode = "adaptive" | "manual" | "profile";

// What the device is used for. "extend" adds a display, "mirror" shows one
// that already exists.
export type SessionUse = "extend" | "mirror";

export type ConnectSessionConfig = {
  encoder?: "h264" | "h265" | "rawpng";
  size?: string;
  profileName?: string;
  runtimeProfile?: "adaptive" | "default";
  captureBackend?: CaptureBackend;
  manualFps?: number;
  manualBitrateKbps?: number;
  touch?: boolean;
  mainScreen?: boolean;
};

export type TrainedProfile = {
  key: string;
  name: string;
  backend: string;
  codec: string;
  objective: string;
  workload: string;
  encoder: "h264" | "h265" | "rawpng";
  bitrateKbps: number;
  fps: number;
  intraOnly: boolean;
  createdUnixMs: number;
};
