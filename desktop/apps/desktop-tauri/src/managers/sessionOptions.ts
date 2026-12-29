import type {
  CaptureBackend, ConnectEncoderMode, ConnectSessionConfig, DeviceBasic, HostProbeBrief, QualityMode,
  SessionUse, TrainedProfile,
} from "../types";
import { resolveExtendBackend, resolveSupportedBackend, type SupportedCaptureBackend } from "./backendPolicy";
import { buildDefaultConnectConfig } from "./connectDefaults";
import presets from "../config/connect-resolution-presets.json";

export type SizePreset = { id: string; label: string; kind: "device_max" | "device_current" | "fixed"; size?: string };

export type SessionOptions = {
  backend: CaptureBackend;
  codec: ConnectEncoderMode;
  quality: QualityMode;
  fps: number;
  mbps: number;
  profileKey: string;
  sizeId: string;
};

export const SIZE_PRESETS = presets.presets as SizePreset[];

// Works without touching anything: daemon-tuned quality at the device's size.
export const DEFAULT_SESSION_OPTIONS: Readonly<SessionOptions> = {
  backend: "auto",
  codec: "h264",
  quality: "adaptive",
  fps: 60,
  mbps: 20,
  profileKey: "",
  sizeId: "device_max",
};

const STORAGE_KEY = "wbeam.session.options.v1";
type Storage = Pick<globalThis.Storage, "getItem" | "setItem">;

function oneOf<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return allowed.includes(value as T) ? (value as T) : fallback;
}

function clampInt(value: unknown, min: number, max: number, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value)
    ? Math.min(max, Math.max(min, Math.round(value)))
    : fallback;
}

// Saved settings outlive app versions, so every field is checked on load.
export function sanitizeOptions(raw: unknown): SessionOptions {
  const value = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const d = DEFAULT_SESSION_OPTIONS;
  return {
    backend: oneOf(value.backend, ["auto", "evdi", "wayland_portal"], d.backend),
    codec: oneOf(value.codec, ["h264", "h265", "rawpng"], d.codec),
    quality: oneOf(value.quality, ["adaptive", "manual", "profile"], d.quality),
    fps: clampInt(value.fps, 24, 120, d.fps),
    mbps: clampInt(value.mbps, 1, 200, d.mbps),
    profileKey: typeof value.profileKey === "string" ? value.profileKey : d.profileKey,
    sizeId: oneOf(value.sizeId, SIZE_PRESETS.map((item) => item.id), d.sizeId),
  };
}

function readAll(storage: Storage): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(storage.getItem(STORAGE_KEY) ?? "{}");
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed as Record<string, unknown> : {};
  } catch {
    return {};
  }
}

export function loadSessionOptions(deviceId: string, storage: Storage = globalThis.localStorage): SessionOptions {
  const all = readAll(storage);
  return sanitizeOptions(Object.prototype.hasOwnProperty.call(all, deviceId) ? all[deviceId] : undefined);
}

export function saveSessionOptions(
  deviceId: string, options: SessionOptions, storage: Storage = globalThis.localStorage,
): void {
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify({ ...readAll(storage), [deviceId]: sanitizeOptions(options) }));
  } catch {
    // Without storage the choice lasts until the window closes.
  }
}

export function isDefaultOptions(options: SessionOptions): boolean {
  return JSON.stringify(sanitizeOptions(options)) === JSON.stringify(DEFAULT_SESSION_OPTIONS);
}

// Only the desktop's own screen sharing can show an existing display. The EVDI
// driver always adds a new one, so it can never mirror.
export function resolveUseBackend(
  use: SessionUse, requested: CaptureBackend, probe: HostProbeBrief,
): SupportedCaptureBackend | null {
  return use === "mirror"
    ? resolveSupportedBackend("wayland_portal", probe)
    : resolveExtendBackend(requested, probe);
}

export function landscapeSize(value: string): string | undefined {
  const match = /^(\d{3,5})x(\d{3,5})$/.exec(value.trim());
  if (!match) return undefined;
  const a = Number(match[1]);
  const b = Number(match[2]);
  if (a < 320 || b < 320) return undefined;
  const even = (n: number) => n - (n % 2);
  return `${even(Math.min(3840, Math.max(640, a, b)))}x${even(Math.min(2160, Math.max(360, Math.min(a, b))))}`;
}

export function sizeForPreset(device: DeviceBasic, sizeId: string): string | undefined {
  const preset = SIZE_PRESETS.find((item) => item.id === sizeId);
  if (preset?.kind === "fixed") return landscapeSize(preset.size ?? "");
  const [first, second] = preset?.kind === "device_current"
    ? [device.resolution, device.maxResolution]
    : [device.maxResolution, device.resolution];
  return landscapeSize(first) ?? landscapeSize(second);
}

export function buildSessionConfig(
  use: SessionUse,
  options: SessionOptions,
  device: DeviceBasic,
  backend: SupportedCaptureBackend,
  profiles: readonly TrainedProfile[] = [],
): ConnectSessionConfig {
  // An extra display already takes the device's own size on the daemon side.
  // A mirrored one does not, so it always needs an explicit size.
  const size = use === "extend" && options.sizeId === DEFAULT_SESSION_OPTIONS.sizeId
    ? undefined
    : sizeForPreset(device, options.sizeId);
  const sized = size ? { size } : {};

  if (options.quality === "manual") {
    return {
      captureBackend: backend, encoder: options.codec, ...sized,
      manualFps: options.fps, manualBitrateKbps: options.mbps * 1000,
    };
  }
  if (options.quality === "profile") {
    const profile = profiles.find((item) => item.key === options.profileKey && item.backend === backend);
    if (!profile) throw new Error("The saved quality profile is no longer available. Pick another one in Options.");
    return { captureBackend: backend, profileName: profile.key, ...sized };
  }
  return { ...buildDefaultConnectConfig(backend), encoder: options.codec, ...sized };
}
