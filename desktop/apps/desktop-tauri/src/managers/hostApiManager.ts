import { invoke } from "@tauri-apps/api/core";
import type {
  ConnectSessionConfig,
  DeviceBasic,
  DevicesBasicResponse,
  HostProbeBrief,
  ServiceStatus,
  StreamStats,
  TrainedProfile,
  VirtualDepsInstallStatus,
  VirtualDoctor,
} from "../types";

function normalizeApiError(err: unknown): string {
  const text = formatUnknownError(err);
  if (text.toLowerCase().includes("timeout")) {
    return "Host API timeout. Check service state and USB connectivity.";
  }
  if (text.includes("curl")) {
    return "Host API unreachable. Verify desktop service is running.";
  }
  return text;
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

async function withTimeout<T>(promise: Promise<T>, ms: number, label: string): Promise<T> {
  let timeoutId: ReturnType<typeof setTimeout> | null = null;
  const timeout = new Promise<never>((_, reject) => {
    timeoutId = setTimeout(() => reject(new Error(`${label} timeout after ${ms}ms`)), ms);
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    if (timeoutId) clearTimeout(timeoutId);
  }
}

export class HostApiManager {
  async getHostName(): Promise<string> {
    return withTimeout(invoke<string>("host_name"), 1500, "host_name");
  }

  async getServiceStatus(): Promise<ServiceStatus> {
    try {
      return await withTimeout(invoke<ServiceStatus>("service_status"), 2000, "service_status");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async getHostProbe(): Promise<HostProbeBrief> {
    try {
      return await withTimeout(invoke<HostProbeBrief>("host_probe_brief"), 2000, "host_probe_brief");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async getDevices(): Promise<DevicesBasicResponse> {
    try {
      return await withTimeout(invoke<DevicesBasicResponse>("list_devices_basic"), 3500, "list_devices_basic");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async serviceAction(action: "service_install" | "service_uninstall" | "service_start" | "service_stop"): Promise<ServiceStatus> {
    try {
      return await withTimeout(invoke<ServiceStatus>(action), 6000, action); // NOSONAR - S6551: dynamic action names are intentional
    } catch (err) {
      throw new Error(normalizeApiError(err));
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
          connectProfileName: connectConfig?.profileName,
          connectRuntimeProfile: connectConfig?.runtimeProfile,
          connectCaptureBackend: connectConfig?.captureBackend,
          connectManualFps: connectConfig?.manualFps,
          connectManualBitrateKbps: connectConfig?.manualBitrateKbps,
          deviceId: device.deviceId,
          touch: connectConfig?.touch === true,
          mainScreen: connectConfig?.mainScreen === true,
        }),
        10000,
        "device_connect",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async screenKeyboard(): Promise<boolean> {
    return withTimeout(invoke<boolean>("screen_keyboard"), 7_000, "screen_keyboard");
  }

  async setScreenKeyboard(on: boolean): Promise<void> {
    try {
      await withTimeout(invoke("set_screen_keyboard", { on }), 7_000, "set_screen_keyboard");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  // Waits for the administrator password; the native side gives up first.
  async allowTouch(): Promise<void> {
    try {
      await withTimeout(invoke("touch_allow"), 185_000, "touch_allow");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async getEvdiDepsDoctor(): Promise<VirtualDoctor> {
    try {
      return await withTimeout(invoke<VirtualDoctor>("evdi_deps_check"), 5000, "evdi_deps_check");
    } catch (err) {
      throw new Error(normalizeApiError(err));
    }
  }

  async listTrainedProfiles(backend: string): Promise<TrainedProfile[]> {
    try {
      return await withTimeout(
        invoke<TrainedProfile[]>("list_trained_profiles", { backend }),
        2500,
        "list_trained_profiles",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err));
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
      throw new Error(normalizeApiError(err));
    }
  }

  async getVirtualDepsInstallStatus(): Promise<VirtualDepsInstallStatus> {
    try {
      return await withTimeout(
        invoke<VirtualDepsInstallStatus>("virtual_install_deps_status"),
        2500,
        "virtual_install_deps_status",
      );
    } catch (err) {
      throw new Error(normalizeApiError(err));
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
      throw new Error(normalizeApiError(err));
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
  async installApp(device: DeviceBasic): Promise<string> {
    return withTimeout(invoke<string>("device_install_app", { serial: device.serial }), 190_000, "device_install_app");
  }

  async pairDevice(address: string, code: string): Promise<string> {
    return withTimeout(invoke<string>("adb_pair_device", { address, code }), 25_000, "adb_pair_device");
  }

  async connectWireless(address: string): Promise<string> {
    return withTimeout(invoke<string>("adb_connect_device", { address }), 20_000, "adb_connect_device");
  }
}
