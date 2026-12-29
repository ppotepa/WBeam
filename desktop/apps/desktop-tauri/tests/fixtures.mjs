export const device = (over = {}) => ({
  serial: "tablet", deviceId: "tablet-id", model: "Tablet", platform: "Android", osVersion: "16", deviceClass: "Tablet",
  resolution: "1600x2560", maxResolution: "1600x2560", apiLevel: "36",
  batteryPercent: "80%", batteryLevel: 80, batteryCharging: false,
  apkInstalled: true, apkVersion: "1", apkMatchesHost: true, apkMatchesDaemon: true,
  streamPort: 5002, streamState: "IDLE", ...over,
});

export const probe = (captureMode = "wayland_portal", availableBackends = ["wayland_portal", "evdi"], over = {}) => ({
  reachable: true, supported: true, os: "linux", session: "wayland", desktop: "gnome",
  captureMode, availableBackends, evdiAvailable: availableBackends.includes("evdi"), ...over,
});

export const stats = (over = {}) => ({
  state: "STREAMING", presentFps: 59.6, clientConnected: true, clientReporting: true, framesSent: 900, bitrateKbps: 14200,
  bitrateEstimated: false, latencyMs: null, size: "2560x1600", encoder: "h264", backend: "evdi",
  uptimeSec: 60, lastError: "", ...over,
});
