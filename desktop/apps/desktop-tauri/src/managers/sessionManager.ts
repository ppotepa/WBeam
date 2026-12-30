import { createMemo, createSignal } from "solid-js";
import { t } from "../i18n";
import { HostApiManager, type ServiceAction } from "./hostApiManager";
import { isStreaming } from "./deviceView";
import { createRefreshCoordinator } from "./refreshCoordinator";
import type {
  CaptureBackend, ConnectSessionConfig, DeviceBasic, HostProbeBrief, ServiceStatus, StreamStats, UnreadyDevice,
} from "../types";

const EMPTY_PROBE: HostProbeBrief = {
  reachable: false,
  os: "unknown",
  session: "unknown",
  desktop: "unknown",
  captureMode: "unknown",
  supported: false,
  availableBackends: [],
  evdiAvailable: false,
};

type DeviceActionName = "connect" | "disconnect" | "install" | "usb";
type DisplayMode = "virtual_monitor" | "duplicate";

export type DeviceActionResult =
  | { ok: true; serial: string; action: DeviceActionName; state: "accepted" }
  | { ok: false; serial: string; action: DeviceActionName; state: "failed"; error: string; foreignApp?: boolean };

// What was last asked for on a device; the daemon does not report it back.
export type StartedSession = { displayMode: DisplayMode; backend?: CaptureBackend };

function actionErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

// A new display normally shows its first picture within a second or two.
const SLOW_START_MS = 10_000;

export function createSessionManager(api: HostApiManager) {
  const [devices, setDevices] = createSignal<DeviceBasic[]>([]);
  const [hostVersion, setHostVersion] = createSignal<string>("");
  const [daemonVersion, setDaemonVersion] = createSignal<string>("");
  const [service, setService] = createSignal<ServiceStatus>({
    available: false,
    installed: false,
    active: false,
    enabled: false,
    summary: "not checked",
  });
  const [loading, setLoading] = createSignal(true);
  const [refreshing, setRefreshing] = createSignal(false);
  const [serviceBusy, setServiceBusy] = createSignal(false);
  // User-initiated errors must not be erased by automatic polling.
  const [error, setError] = createSignal<string>("");
  const [serviceRefreshError, setServiceRefreshError] = createSignal("");
  const [devicesRefreshError, setDevicesRefreshError] = createSignal("");
  const [deviceSnapshotStale, setDeviceSnapshotStale] = createSignal(false);
  const [deviceActionErrors, setDeviceActionErrors] = createSignal<Record<string, string>>({});
  const [deviceActionBusy, setDeviceActionBusy] = createSignal<string[]>([]);
  const [hostProbe, setHostProbe] = createSignal<HostProbeBrief>(EMPTY_PROBE);
  const [refreshInFlight, setRefreshInFlight] = createSignal(false);
  const [unreadyDevices, setUnreadyDevices] = createSignal<UnreadyDevice[]>([]);
  const [streamStats, setStreamStats] = createSignal<Record<string, StreamStats>>({});
  const [startedSessions, setStartedSessions] = createSignal<Record<string, StartedSession>>({});
  // Over Wi-Fi a device can come back under another serial while its stream goes on.
  // Its id is missing after a read that failed, so its serial counts as well.
  const startedSession = (device: DeviceBasic): StartedSession | undefined =>
    startedSessions()[device.deviceId] ?? startedSessions()[device.serial];
  const [slowStarts, setSlowStarts] = createSignal<string[]>([]);
  const startingSince = new Map<string, number>();
  let lastDevicesKey = "";
  let lastServiceKey = "";
  let lastProbeKey = "";
  let lastVersionKey = "";
  // A manual device action can fetch service/probe concurrently with an
  // earlier background poll. Only the newest response may update each state.
  let serviceStatusRequestId = 0;
  let devicesRequestId = 0;
  let hostProbeRequestId = 0;
  let nextDevicesPollAt = 0;
  let devicesPollIntervalMs = 5000;
  const DEVICES_POLL_MIN_MS = 1200;
  const DEVICES_POLL_MAX_MS = 7000;

  const refreshError = createMemo(() =>
    [serviceRefreshError(), devicesRefreshError()].filter(Boolean).join(" · "),
  );

  // Which action caused each error. The launcher's own refusals count as connect.
  const errorSources = new Map<string, DeviceActionName>();

  function setDeviceActionError(serial: string, message: string, source: DeviceActionName = "connect"): void {
    if (message) errorSources.set(serial, source);
    else errorSources.delete(serial);
    setDeviceActionErrors((prev) => {
      const next = { ...prev };
      if (message) next[serial] = message;
      else delete next[serial];
      return next;
    });
  }

  const serviceState = createMemo<"running" | "stopped" | "missing">(() => {
    if (!service().installed) return "missing";
    if (!service().active) return "stopped";
    return "running";
  });

  async function loadServiceStatus(): Promise<boolean> {
    const requestId = ++serviceStatusRequestId;
    try {
      const next = await api.getServiceStatus();
      if (requestId !== serviceStatusRequestId) return false;
      setServiceRefreshError("");
      const nextKey = JSON.stringify(next);
      if (nextKey !== lastServiceKey) {
        setService(next);
        lastServiceKey = nextKey;
        return true;
      }
      return false;
    } catch (err) {
      // A late failed request must not replace a newer valid service status.
      if (requestId === serviceStatusRequestId) {
        setServiceRefreshError(t("error.serviceRefresh", { detail: actionErrorMessage(err) }));
      }
      return false;
    }
  }

  async function loadHostProbe(): Promise<boolean> {
    const requestId = ++hostProbeRequestId;
    try {
      const next = await api.getHostProbe();
      if (requestId !== hostProbeRequestId) return false;
      const nextKey = JSON.stringify(next);
      if (nextKey !== lastProbeKey) {
        setHostProbe(next);
        lastProbeKey = nextKey;
        return true;
      }
      return false;
    } catch {
      // A stale failure must not reset a valid newer probe to unsupported.
      if (requestId !== hostProbeRequestId) return false;
      const nextKey = JSON.stringify(EMPTY_PROBE);
      if (nextKey !== lastProbeKey) {
        setHostProbe(EMPTY_PROBE);
        lastProbeKey = nextKey;
        return true;
      }
      return false;
    }
  }

  // A start that failed late (for example by timeout) is over once the picture runs.
  // Errors of disconnect and install still describe something that went wrong.
  function clearStartErrorsOfStreaming(list: DeviceBasic[]): void {
    for (const device of list) {
      const source = errorSources.get(device.serial);
      if ((isStreaming(device.streamState) && source === "connect") || (device.usbState === "ready" && source === "usb")) {
        setDeviceActionError(device.serial, "");
      }
    }
  }

  async function loadDevices(initial = false, force = false): Promise<boolean> {
    const now = Date.now();
    if (!force && now < nextDevicesPollAt) {
      return false;
    }
    const requestId = ++devicesRequestId;
    let changed = false;
    if (initial) setLoading(true);
    try {
      const response = await api.getDevices();
      // A newer read began meanwhile, for example after Stop. It has the last word.
      if (requestId !== devicesRequestId) return false;
      if (response.error) {
        // The daemon can report an ADB failure as an ordinary HTTP response
        // with devices: []. Do not treat that as a successful empty snapshot.
        setDevicesRefreshError(response.error);
        setDeviceSnapshotStale(true);
        devicesPollIntervalMs = Math.min(DEVICES_POLL_MAX_MS, devicesPollIntervalMs + 5000);
        nextDevicesPollAt = Date.now() + devicesPollIntervalMs;
        return false;
      }
      const nextDevices = response.devices || [];
      clearStartErrorsOfStreaming(nextDevices);
      const nextUnready = response.unreadyDevices ?? [];
      if (JSON.stringify(nextUnready) !== JSON.stringify(unreadyDevices())) {
        setUnreadyDevices(nextUnready);
        changed = true;
      }
      const nextDevicesKey = JSON.stringify(nextDevices);
      if (nextDevicesKey !== lastDevicesKey) {
        setDevices(nextDevices);
        lastDevicesKey = nextDevicesKey;
        changed = true;
      }

      const nextHostVersion = response.hostApkVersion || "";
      const nextDaemonVersion = response.daemonApkVersion || "";
      const nextVersionKey = `${nextHostVersion}|${nextDaemonVersion}`;
      if (nextVersionKey !== lastVersionKey) {
        setHostVersion(nextHostVersion);
        setDaemonVersion(nextDaemonVersion);
        lastVersionKey = nextVersionKey;
        changed = true;
      }

      setDevicesRefreshError("");
      setDeviceSnapshotStale(false);
      if (force || changed) {
        devicesPollIntervalMs = DEVICES_POLL_MIN_MS;
      } else {
        devicesPollIntervalMs = Math.min(DEVICES_POLL_MAX_MS, devicesPollIntervalMs + 400);
      }
      nextDevicesPollAt = Date.now() + devicesPollIntervalMs;
    } catch (err) {
      if (requestId !== devicesRequestId) return false;
      // A transient ADB/API failure must not wipe a previously observed device
      // list or a user-action error. Keep the last successful snapshot marked stale.
      setDevicesRefreshError(t("error.deviceRefresh", { detail: actionErrorMessage(err) }));
      setDeviceSnapshotStale(true);
      devicesPollIntervalMs = Math.min(DEVICES_POLL_MAX_MS, devicesPollIntervalMs + 5000);
      nextDevicesPollAt = Date.now() + devicesPollIntervalMs;
    } finally {
      if (initial) setLoading(false);
    }
    return changed;
  }

  // Live numbers are extra information: a failed read leaves the card without
  // them and is never reported as an error of the stream itself.
  async function loadStreamStats(): Promise<void> {
    // A start that failed leaves the daemon idle, with the reason in its error.
    const targets = devices().filter((d) => d.streamState === "STREAMING" || d.streamState === "ERROR"
      || (d.streamState === "IDLE" && startedSession(d) !== undefined));
    if (targets.length === 0) {
      if (Object.keys(streamStats()).length > 0) setStreamStats({});
      return;
    }
    const entries = await Promise.all(targets.map(async (device) => {
      try {
        return [device.serial, await api.getStreamStats(device)] as const;
      } catch {
        return [device.serial, null] as const;
      }
    }));
    const next: Record<string, StreamStats> = {};
    for (const [serial, stats] of entries) if (stats) next[serial] = stats;
    setStreamStats(next);
  }

  function noteSlowStarts(): void {
    const starting = devices().filter((d) => d.streamState === "STARTING").map((d) => d.serial);
    for (const serial of startingSince.keys()) if (!starting.includes(serial)) startingSince.delete(serial);
    for (const serial of starting) if (!startingSince.has(serial)) startingSince.set(serial, Date.now());
    const slow = starting.filter((serial) => Date.now() - (startingSince.get(serial) ?? 0) >= SLOW_START_MS);
    if (slow.join("\n") !== slowStarts().join("\n")) setSlowStarts(slow);
  }

  const refreshCoordinator = createRefreshCoordinator(
    async ({ forceDevices }) => {
      await Promise.all([loadServiceStatus(), loadHostProbe()]);
      // Keep ADB devices visible when the host service is stopped. Periodic
      // reads retain adaptive backoff; queued user/visibility reads can force.
      await loadDevices(loading(), forceDevices);
      noteSlowStarts();
      // Live numbers that nobody sees are not worth asking for.
      if (!globalThis.document?.hidden) await loadStreamStats();
    },
    (busy, interactive) => {
      setRefreshInFlight(busy);
      setRefreshing(interactive);
    },
  );

  function refreshSnapshot(options?: { silent?: boolean; forceDevices?: boolean }): Promise<void> {
    const silent = options?.silent ?? false;
    return refreshCoordinator.refresh({
      silent,
      forceDevices: options?.forceDevices ?? !silent,
    });
  }

  // Service actions return authoritative state; keep the cached snapshot
  // key in sync so the next poll can detect a real state change correctly.
  function applyServiceActionResult(next: ServiceStatus): void {
    ++serviceStatusRequestId;
    setService(next);
    lastServiceKey = JSON.stringify(next);
    setServiceRefreshError("");
  }

  async function callServiceAction(action: ServiceAction) {
    setServiceBusy(true);
    setError("");
    ++serviceStatusRequestId; // discard a pre-action poll already in flight
    try {
      applyServiceActionResult(await api.serviceAction(action));
    } catch (err) {
      setError(actionErrorMessage(err));
      await loadServiceStatus();
    } finally {
      await loadHostProbe();
      setServiceBusy(false);
    }
  }

  async function upgradeService() {
    setServiceBusy(true);
    setError("");
    ++serviceStatusRequestId; // invalidate service status fetched before upgrade
    try {
      await api.serviceAction("service_update");
      // The new service may not answer yet; the old one's version is no longer true.
      setDaemonVersion("");
      lastVersionKey = "";
      await refreshSnapshot();
    } catch (err) {
      setError(actionErrorMessage(err));
      await loadServiceStatus();
    } finally {
      await loadHostProbe();
      setServiceBusy(false);
    }
  }

  // One action per device at a time; its outcome stays on the device's card.
  async function runDeviceAction(
    device: DeviceBasic, action: DeviceActionName, work: () => Promise<unknown>,
  ): Promise<DeviceActionResult> {
    const { serial } = device;
    const key = `${serial}:${action}`;
    if (deviceActionBusy().some((entry) => entry.startsWith(`${serial}:`))) {
      return { ok: false, serial, action, state: "failed", error: t("block.actionRunning") };
    }
    setDeviceActionBusy((prev) => [...prev, key]);
    setDeviceActionError(serial, "");
    setError("");
    try {
      await work();
      // Until the new state is here, the card would offer the button that was just used.
      await Promise.all([loadServiceStatus(), loadHostProbe(), loadDevices(false, true)]);
      return { ok: true, serial, action, state: "accepted" };
    } catch (err) {
      const message = actionErrorMessage(err);
      setDeviceActionError(serial, message, action);
      const foreignApp = err instanceof Error && err.name === "ForeignApp";
      return { ok: false, serial, action, state: "failed", error: message, ...(foreignApp ? { foreignApp } : {}) };
    } finally {
      setDeviceActionBusy((prev) => prev.filter((entry) => entry !== key));
    }
  }

  // The card says which step the device is at; it stays busy throughout.
  async function installFirst(device: DeviceBasic, replace: boolean): Promise<void> {
    const swap = (from: DeviceActionName, to: DeviceActionName) => setDeviceActionBusy(
      (prev) => prev.map((entry) => entry === `${device.serial}:${from}` ? `${device.serial}:${to}` : entry),
    );
    swap("connect", "install");
    try {
      await api.installApp(device, replace);
    } finally {
      swap("install", "connect");
    }
  }

  // `prepare` runs while the device is already marked busy, so slow checks
  // cannot be started twice. Success means accepted, NOT confirmed STREAMING.
  async function connectDevice(
    device: DeviceBasic,
    displayMode: DisplayMode,
    connectConfig?: ConnectSessionConfig | (() => ConnectSessionConfig),
    prepare?: () => Promise<void>,
    install?: "install" | "replace",
  ): Promise<DeviceActionResult> {
    return runDeviceAction(device, "connect", async () => {
      if (install) await installFirst(device, install === "replace");
      await prepare?.();
      const config = typeof connectConfig === "function" ? connectConfig() : connectConfig;
      const started: StartedSession = { displayMode, backend: config?.captureBackend };
      setStartedSessions((prev) => ({ ...prev, [device.deviceId || device.serial]: started, [device.serial]: started }));
      await api.connectDevice(device, displayMode, config);
    });
  }

  async function connectUsb(device: DeviceBasic): Promise<DeviceActionResult> {
    return runDeviceAction(device, "usb", () => api.connectUsb(device.serial));
  }

  async function disconnectDevice(device: DeviceBasic): Promise<DeviceActionResult> {
    return runDeviceAction(device, "disconnect", async () => {
      await api.disconnectDevice(device);
      const stopped = startedSession(device);
      setStartedSessions((prev) => Object.fromEntries(Object.entries(prev).filter(([, entry]) => entry !== stopped)));
    });
  }

  return {
    devices,
    hostVersion,
    daemonVersion,
    service,
    loading,
    refreshing,
    serviceBusy,
    error,
    refreshError,
    deviceSnapshotStale,
    deviceActionErrors,
    deviceActionBusy,
    hostProbe,
    refreshInFlight,
    serviceState,
    refreshSnapshot,
    callServiceAction,
    upgradeService,
    connectDevice,
    connectUsb,
    disconnectDevice,
    unreadyDevices,
    streamStats,
    startedSession,
    slowStarts,
    setDeviceActionError,
    setError,
  };
}
