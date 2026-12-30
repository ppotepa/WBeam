import type {
  CaptureBackend, ConnectEncoderMode, ConnectSessionConfig, DeviceBasic, HostProbeBrief, Monitor, QualityMode,
  SessionUse,
} from "../types";
import { t } from "../i18n";
import {
  mirrorBackend, mirrorsSilently, ownBackend, resolveExtendBackend, resolveSupportedBackend,
  type ProbeCapabilities, type SupportedCaptureBackend,
} from "./backendPolicy";
import { buildDefaultConnectConfig } from "./connectDefaults";
import { isWirelessSerial } from "./deviceView";
import presets from "../config/connect-resolution-presets.json";

export type SizePreset = { id: string; label: string; kind: "device_max" | "device_current" | "fixed"; size?: string };

export type SessionOptions = {
  backend: CaptureBackend;
  codec: ConnectEncoderMode;
  quality: QualityMode;
  fps: number;
  // Data rate of fixed quality, 0 for what suits the picture.
  mbps: number;
  sizeId: string;
  touch: boolean;
  mainScreen: boolean;
  // Both off until asked for: they reach beyond the picture.
  audio: boolean;
  clipboard: boolean;
  // The connector of the screen to mirror, empty for the main one.
  monitor: string;
  // "Start when it is connected", and what such a start does.
  autoStart: boolean;
  lastUse: SessionUse;
};

export const SIZE_PRESETS = presets.presets as SizePreset[];

// Works without touching anything: daemon-tuned quality at the device's size.
export const DEFAULT_SESSION_OPTIONS: Readonly<SessionOptions> = {
  backend: "auto",
  codec: "h264",
  quality: "adaptive",
  fps: 60,
  mbps: 0,
  sizeId: "device_max",
  touch: true,
  mainScreen: false,
  audio: false,
  clipboard: false,
  monitor: "",
  autoStart: false,
  lastUse: "extend",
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
  const quality = oneOf(value.quality, ["adaptive", "manual"], d.quality);
  return {
    backend: oneOf(value.backend, ["auto", "gnome", "kde", "wlroots", "evdi", "wayland_portal"], d.backend),
    codec: oneOf(value.codec, ["h264", "h265"], d.codec),
    quality,
    fps: clampInt(value.fps, 24, 120, d.fps),
    // Earlier versions saved a rate with automatic quality too, where it did nothing.
    mbps: quality === "manual" ? clampInt(value.mbps, 0, 200, d.mbps) : d.mbps,
    sizeId: oneOf(value.sizeId, SIZE_PRESETS.map((item) => item.id), d.sizeId),
    touch: typeof value.touch === "boolean" ? value.touch : d.touch,
    mainScreen: typeof value.mainScreen === "boolean" ? value.mainScreen : d.mainScreen,
    audio: value.audio === true,
    clipboard: value.clipboard === true,
    monitor: typeof value.monitor === "string" && value.monitor.length <= 64 ? value.monitor : d.monitor,
    autoStart: typeof value.autoStart === "boolean" ? value.autoStart : d.autoStart,
    lastUse: oneOf(value.lastUse, ["extend", "mirror"], d.lastUse),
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
  // What was used last is not a choice made in Options.
  return JSON.stringify(sanitizeOptions({ ...options, lastUse: DEFAULT_SESSION_OPTIONS.lastUse }))
    === JSON.stringify(DEFAULT_SESSION_OPTIONS);
}

// Where the desktop asks which screen to mirror at every start, only
// extending can start by itself.
export function startsByItself(
  options: Pick<SessionOptions, "autoStart" | "lastUse">, probe: ProbeCapabilities,
): boolean {
  return options.autoStart && (options.lastUse === "extend" || mirrorsSilently(probe));
}

export function anyStartsByItself(probe: ProbeCapabilities, storage: Storage = globalThis.localStorage): boolean {
  return Object.values(readAll(storage)).some((saved) => startsByItself(sanitizeOptions(saved), probe));
}

// The other ways always add a new display, so they can never mirror.
export function resolveUseBackend(
  use: SessionUse, options: Pick<SessionOptions, "backend" | "touch" | "mainScreen">, probe: HostProbeBrief,
): SupportedCaptureBackend | null {
  if (use === "mirror") return mirrorBackend(probe);
  // A saved way that this computer no longer has counts as Automatic.
  const chosen = resolveExtendBackend(options.backend, probe) ? options.backend : "auto";
  // Without the desktop's own display, only the driver's can take touches or become the main screen.
  const needsDriver = !ownBackend(probe)
    && ((options.touch && probe.touch === "ready")
      || (options.mainScreen && probe.touch !== undefined && probe.touch !== "unsupported"));
  const driver = chosen === "auto" && needsDriver ? resolveSupportedBackend("evdi", probe) : null;
  return driver ?? resolveExtendBackend(chosen, probe);
}

// An added display that the streamer can tell apart from the others.
export function isOwnDisplay(backend: SupportedCaptureBackend | null): boolean {
  return backend === "gnome" || backend === "kde" || backend === "wlroots" || backend === "evdi";
}

// Touch needs a display that the desktop knows: an added one of its own, or the
// one that is mirrored. Only an added one can become the main screen.
export function displayConfig(
  use: SessionUse, backend: SupportedCaptureBackend, options: SessionOptions,
): Pick<ConnectSessionConfig, "touch" | "mainScreen"> {
  const added = use === "extend" && isOwnDisplay(backend);
  return {
    ...(options.touch && (added || use === "mirror") ? { touch: true } : {}),
    ...(options.mainScreen && added ? { mainScreen: true } : {}),
  };
}

// Others can read the key in the start command there, so it must open neither
// input nor the clipboard.
export function exposedKey(device: Pick<DeviceBasic, "serial" | "apiLevel" | "usbState">): string {
  // The key goes to the app through the cable and nowhere else.
  if (device.usbState) return "";
  if (Number(device.apiLevel) < 24) return t("touch.problemAndroid");
  return /:5555$|\._adb\._tcp/.test(device.serial) ? t("touch.problemUnencrypted") : "";
}

// Why touch can't work with this device, as the native side decides it.
export function touchProblem(
  device: Pick<DeviceBasic, "serial" | "apiLevel" | "usbState">, probe: HostProbeBrief, backend: SupportedCaptureBackend | null,
): string {
  // KDE and Sway take input for their own displays themselves.
  const own = backend === "kde" || backend === "wlroots";
  if (probe.touch === "unsupported" && !own) return t("touch.problemGnome");
  const exposed = exposedKey(device);
  if (exposed) return exposed;
  // The desktop's own display takes touches without the permission.
  if (probe.touch !== "ready" && backend !== "gnome" && !own) return t("touch.problemPermission");
  return "";
}

// What a start from the card will do, in a sentence or two.
export function startHint(
  device: Pick<DeviceBasic, "serial" | "apiLevel" | "usbState">,
  options: SessionOptions,
  extendBackend: SupportedCaptureBackend | null,
  probe: HostProbeBrief,
): string {
  const hints: string[] = [];
  if (extendBackend === "wayland_portal") hints.push(t("hint.portalAsks"));
  if (options.touch && isOwnDisplay(extendBackend) && !touchProblem(device, probe, extendBackend)) {
    hints.push(t("hint.touch"));
  } else if (options.touch && mirrorBackend(probe) && !touchProblem(device, probe, mirrorBackend(probe))) {
    hints.push(t("hint.touchMirror"));
  }
  return hints.join(" ");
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

// The data rate that suits a picture, in Mbit/s: a share of a bit for every
// pixel, within what a cable or Wi-Fi carries without trouble.
export function defaultMbps(size: string | undefined, fps: number, codec: ConnectEncoderMode, wireless: boolean): number {
  const [width, height] = (size ?? "1920x1080").split("x").map(Number);
  const bits = width * height * fps * (codec === "h265" ? 0.13 : 0.2);
  const [least, most] = wireless ? [8, 30] : [12, 60];
  return Math.round(Math.min(most, Math.max(least, bits / 1_000_000)));
}

// The rate that fixed quality uses with these options on this device.
export function fixedMbps(options: SessionOptions, device: DeviceBasic): number {
  const rate = options.mbps
    || defaultMbps(sizeForPreset(device, options.sizeId), options.fps, options.codec, isWirelessSerial(device.serial));
  // A rate saved for H.264 may be more than the service takes for H.265.
  return Math.min(rate, mostMbps(options.codec));
}

export const mostMbps = (codec: ConnectEncoderMode): number => (codec === "h265" ? 100 : 200);

export function buildSessionConfig(
  use: SessionUse,
  options: SessionOptions,
  device: DeviceBasic,
  backend: SupportedCaptureBackend,
  monitors: readonly Monitor[] = [],
): ConnectSessionConfig {
  // An extra display already takes the device's own size on the daemon side.
  // A mirrored one does not, so it always needs an explicit size.
  const size = use === "extend" && options.sizeId === DEFAULT_SESSION_OPTIONS.sizeId
    ? undefined
    : sizeForPreset(device, options.sizeId);
  // A screen that is gone gives way to the main one.
  // Screens are listed only where the desktop mirrors the chosen one itself.
  const monitor = use === "mirror" && monitors.some((item) => item.connector === options.monitor)
    ? { monitor: options.monitor }
    : {};
  const sized = {
    ...(size ? { size } : {}), ...monitor, ...displayConfig(use, backend, options),
    ...(options.audio ? { audio: true } : {}),
    ...(options.clipboard && !exposedKey(device) ? { clipboard: true } : {}),
  };

  if (options.quality === "manual") {
    return {
      // The profile tells the service to leave these values alone.
      captureBackend: backend, runtimeProfile: "default", encoder: options.codec, ...sized,
      manualFps: options.fps, manualBitrateKbps: fixedMbps(options, device) * 1000,
    };
  }
  return { ...buildDefaultConnectConfig(backend), encoder: options.codec, ...sized };
}
