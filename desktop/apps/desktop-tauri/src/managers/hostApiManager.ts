import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { say, t, type Key } from "../i18n";
import type {
  ConnectSessionConfig,
  DeviceBasic,
  DevicesBasicResponse,
  HostProbeBrief,
  ServiceStatus,
  StreamStats,
  VirtualDepsInstallStatus,
  VirtualDoctor, NewRelease, PairingQr, Transfer, WirelessService,
} from "../types";
import type { FileDrag } from "./fileTransfer";

type ApiOperation = "device" | "service" | "driver" | "list" | "touch";

const TIMEOUT_TEXT: Record<ApiOperation, Key> = {
  device: "error.timeoutDevice",
  service: "error.timeoutService",
  driver: "error.timeoutDriver",
  list: "error.timeoutList",
  touch: "error.timeoutTouch",
};

function normalizeApiError(err: unknown, operation: ApiOperation): string {
  const text = formatUnknownError(err);
  // curl errors come from the background service, even when they say "timed out".
  if (text.includes("curl")) {
    console.warn(text);
    return t("error.unreachable");
  }
  const lower = text.toLowerCase();
  if (lower.includes("timeout") || lower.includes("timed out")) {
    console.warn(text);
    return t(TIMEOUT_TEXT[operation]);
  }
  return say(text);
}

function formatUnknownError(err: unknown): string {
  if (err == null) return "unknown error";
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  if (typeof err === "number" || typeof err === "boolean" || typeof err === "bigint") return String(err);
  if (typeof err === "symbol") return err.description ?? err.toString();
  if (typeof err === "object") {
    try {
      return JSON.stringify(err);
    } catch {
      return "unknown error";
    }
  }
  return "unknown error";
}

class PanelTimeoutError extends Error {}

async function withTimeout<T>(promise: Promise<T>, ms: number, label: string): Promise<T> {
  let timeoutId: ReturnType<typeof setTimeout> | null = null;
  const timeout = new Promise<never>((_, reject) => {
    timeoutId = setTimeout(() => reject(new PanelTimeoutError(`${label} timeout after ${ms}ms`)), ms);
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    if (timeoutId) clearTimeout(timeoutId);
  }
}

// Only the panel's own time limit gets the device message; other errors pass unchanged.
function rethrowOwnTimeout(err: unknown): never {
  if (err instanceof PanelTimeoutError) {
    console.warn(err.message);
    throw new Error(t(TIMEOUT_TEXT.device));
  }
  const text = formatUnknownError(err);
  if (say(text) !== text) throw new Error(say(text));
  throw err;
}

export type ServiceAction = "service_install" | "service_uninstall" | "service_start" | "service_stop" | "service_update";

export class HostApiManager {
  async getHostName(): Promise<string> {
    return withTimeout(invoke<string>("host_name"), 1500, "host_name");
  }

  async getServiceStatus(): Promise<ServiceStatus> {
    try {
      return await withTimeout(invoke<ServiceStatus>("service_status"), 2000, "service_status");
    } catch (err) {
      throw new Error(normalizeApiError(err, "service"));
    }
  }

  async getHostProbe(): Promise<HostProbeBrief> {
    try {
      return await withTimeout(invoke<HostProbeBrief>("host_probe_brief"), 2000, "host_probe_brief");
    } catch (err) {
      throw new Error(normalizeApiError(err, "service"));
    }
  }

  async getDevices(): Promise<DevicesBasicResponse> {
    try {
      const response = await withTimeout(invoke<DevicesBasicResponse>("list_devices_basic"), 3500, "list_devices_basic");
      return response.error ? { ...response, error: say(response.error) } : response;
    } catch (err) {
      throw new Error(normalizeApiError(err, "list"));
    }
  }

  async serviceAction(action: ServiceAction): Promise<ServiceStatus> {
    try {
      // Longer than the native side takes at most, so that its own answer arrives.
      return await withTimeout(invoke<ServiceStatus>(action), action === "service_update" ? 80000 : 30000, action);
    } catch (err) {
      throw new Error(normalizeApiError(err, "service"));
    }
  }

  async connectDevice(
    device: DeviceBasic,
    displayMode: "virtual_monitor" | "duplicate",
    connectConfig?: ConnectSessionConfig,
  ): Promise<void> {
    try {
      await withTimeout(
        invoke<string>("device_connect", {
          serial: device.serial,
          streamPort: device.streamPort,
          displayMode,
          connectEncoder: connectConfig?.encoder,
          connectSize: connectConfig?.size,
          connectRuntimeProfile: connectConfig?.runtimeProfile,
          connectCaptureBackend: connectConfig?.captureBackend,
          connectManualFps: connectConfig?.manualFps,
          connectManualBitrateKbps: connectConfig?.manualBitrateKbps,
          deviceId: device.deviceId,
          touch: connectConfig?.touch === true,
          mainScreen: connectConfig?.mainScreen === true,
          monitor: connectConfig?.monitor,
          audio: connectConfig?.audio === true,
          clipboard: connectConfig?.clipboard === true,
        }),
        45000,
        "device_connect",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err, "device"));
    }
  }

  async screenKeyboard(): Promise<boolean> {
    return withTimeout(invoke<boolean>("screen_keyboard"), 7_000, "screen_keyboard");
  }

  async setScreenKeyboard(on: boolean): Promise<void> {
    try {
      await withTimeout(invoke("set_screen_keyboard", { on }), 7_000, "set_screen_keyboard");
    } catch (err) {
      throw new Error(normalizeApiError(err, "touch"));
    }
  }

  // Waits for the administrator password; the native side gives up first.
  async allowTouch(): Promise<void> {
    try {
      await withTimeout(invoke("touch_allow"), 185_000, "touch_allow");
    } catch (err) {
      throw new Error(normalizeApiError(err, "touch"));
    }
  }

  async setBackground(on: boolean): Promise<void> {
    await withTimeout(invoke("set_background", { on }), 2500, "set_background");
  }

  async startAtLogin(): Promise<boolean> {
    return withTimeout(invoke<boolean>("start_at_login"), 2500, "start_at_login");
  }

  async setStartAtLogin(on: boolean): Promise<void> {
    try {
      await withTimeout(invoke("set_start_at_login", { on }), 2500, "set_start_at_login");
    } catch (err) {
      throw new Error(say(formatUnknownError(err)));
    }
  }

  // The native side shows it only while the window is hidden.
  async notify(title: string, body: string): Promise<void> {
    await invoke("notify_if_hidden", { title, body }).catch((err: unknown) => console.warn(err));
  }

  async getEvdiDepsDoctor(): Promise<VirtualDoctor> {
    try {
      const doctor = await withTimeout(invoke<VirtualDoctor>("evdi_deps_check"), 5000, "evdi_deps_check");
      return { ...doctor, message: say(doctor.message) };
    } catch (err) {
      throw new Error(normalizeApiError(err, "driver"));
    }
  }

  async startVirtualDepsInstall(): Promise<string> {
    try {
      return await withTimeout(
        invoke<string>("virtual_install_deps_start"),
        2500,
        "virtual_install_deps_start",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err, "driver"));
    }
  }

  async getVirtualDepsInstallStatus(): Promise<VirtualDepsInstallStatus> {
    try {
      const status = await withTimeout(
        invoke<VirtualDepsInstallStatus>("virtual_install_deps_status"),
        2500,
        "virtual_install_deps_status",
      );
      return { ...status, message: say(status.message) };
    } catch (err) {
      throw new Error(normalizeApiError(err, "driver"));
    }
  }

  async disconnectDevice(device: DeviceBasic): Promise<void> {
    try {
      await withTimeout(
        invoke<string>("device_disconnect", { serial: device.serial, streamPort: device.streamPort }),
        8000,
        "device_disconnect",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err, "device"));
    }
  }

  async getStreamStats(device: DeviceBasic): Promise<StreamStats | null> {
    return withTimeout(
      invoke<StreamStats | null>("device_stream_stats", { serial: device.serial, streamPort: device.streamPort }),
      2000,
      "device_stream_stats",
    );
  }

  // Copying the package over Wi-Fi can take a while; the native side has its
  // own, slightly shorter limit and reports the real reason.
  // `replace` removes the app on the device first.
  async installApp(device: DeviceBasic, replace = false): Promise<string> {
    try {
      return await withTimeout(
        invoke<string>("device_install_app", { serial: device.serial, replace }), 190_000, "device_install_app",
      );
    } catch (err) {
      if (formatUnknownError(err) !== "@install-signature") rethrowOwnTimeout(err);
      // Only removing the app helps, so the card offers that.
      const foreign = new Error(say("@install-signature"));
      foreign.name = "ForeignApp";
      throw foreign;
    }
  }

  async pairDevice(address: string, code: string): Promise<string> {
    try {
      return await withTimeout(invoke<string>("adb_pair_device", { address, code }), 25_000, "adb_pair_device");
    } catch (err) {
      rethrowOwnTimeout(err);
    }
  }

  async findWireless(): Promise<WirelessService[]> {
    try {
      return await withTimeout(invoke<WirelessService[]>("adb_mdns_services"), 22_000, "adb_mdns_services");
    } catch (err) {
      throw new Error(normalizeApiError(err, "device"));
    }
  }

  async pairingQr(): Promise<PairingQr> {
    try {
      return await withTimeout(invoke<PairingQr>("pairing_qr"), 2500, "pairing_qr");
    } catch (err) {
      throw new Error(normalizeApiError(err, "device"));
    }
  }

  async pairQr(address: string, password: string): Promise<void> {
    try {
      await withTimeout(invoke("adb_pair_qr", { address, password }), 25_000, "adb_pair_qr");
    } catch (err) {
      rethrowOwnTimeout(err);
    }
  }

  async disconnectWireless(serial: string): Promise<void> {
    try {
      await withTimeout(invoke("adb_disconnect_device", { serial }), 22_000, "adb_disconnect_device");
    } catch (err) {
      rethrowOwnTimeout(err);
    }
  }

  // The answer can wait for GitHub; without one there is nothing to say.
  async newerRelease(): Promise<NewRelease | null> {
    return withTimeout(invoke<NewRelease | null>("newer_release"), 15_000, "newer_release").catch(() => null);
  }

  async openReleasePage(): Promise<void> {
    await invoke("open_release_page").catch((err: unknown) => console.warn(err));
  }

  async writeProblemReport(details: string, hide: string[]): Promise<string> {
    try {
      return await withTimeout(invoke<string>("write_problem_report", { details, hide }), 60_000, "write_problem_report");
    } catch (err) {
      throw new Error(say(formatUnknownError(err)));
    }
  }

  // Best effort: a start sets the ports up again anyway.
  async preparePorts(device: DeviceBasic): Promise<void> {
    await invoke("device_prepare_ports", { serial: device.serial, streamPort: device.streamPort })
      .catch((err: unknown) => console.warn(err));
  }

  async sendFiles(serial: string, paths: string[]): Promise<void> {
    try {
      await withTimeout(invoke("send_files", { serial, paths }), 5000, "send_files");
    } catch (err) {
      throw new Error(say(formatUnknownError(err)));
    }
  }

  async filesStatus(serial: string): Promise<Transfer> {
    const transfer = await withTimeout(invoke<Transfer>("files_status", { serial }), 2500, "files_status");
    return { ...transfer, error: transfer.error ? say(transfer.error) : "" };
  }

  async cancelFiles(serial: string): Promise<void> {
    await withTimeout(invoke("cancel_files", { serial }), 2500, "cancel_files");
  }

  // Stays until the user has chosen, so it has no time limit.
  async pickFiles(): Promise<string[]> {
    return invoke<string[]>("pick_files");
  }

  // Files dragged over the window. GTK gives the place in the page's own pixels.
  async onFileDrop(handle: (drag: FileDrag) => void): Promise<() => void> {
    return getCurrentWebview().onDragDropEvent(({ payload }) => handle(payload));
  }

  // Switches a device without USB debugging over, so that its app answers.
  async connectUsb(serial: string): Promise<void> {
    try {
      await withTimeout(invoke("usb_connect", { serial }), 15_000, "usb_connect");
    } catch (err) {
      rethrowOwnTimeout(err);
    }
  }

  async connectWireless(address: string): Promise<string> {
    try {
      return await withTimeout(invoke<string>("adb_connect_device", { address }), 20_000, "adb_connect_device");
    } catch (err) {
      rethrowOwnTimeout(err);
    }
  }
}
