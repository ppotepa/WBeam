import type { ConnectSessionConfig, DeviceBasic, SessionUse, TrainedProfile, VirtualDoctor } from "../types";
import type { HostApiManager } from "./hostApiManager";
import type { createSessionManager, DeviceActionResult } from "./sessionManager";
import { decideAutoConnectBackend } from "./autoconnectPolicy";
import { resolveExtendBackend, resolveSupportedBackend, type SupportedCaptureBackend } from "./backendPolicy";
import { connectBlockReason } from "./deviceView";
import { buildSessionConfig, resolveUseBackend, type SessionOptions } from "./sessionOptions";

type Session = ReturnType<typeof createSessionManager>;
type Api = Pick<HostApiManager, "getEvdiDepsDoctor" | "listTrainedProfiles">;

const STALE = "The device list is out of date. Refresh it and try again.";
const GONE = "The device was disconnected. Connect it again.";

export type StartAllResult = { started: number; skipped: number; failed: number; reason: string };

// Every start goes through here: the card buttons and "Extend to all devices".
export function createSessionLauncher(api: Api, session: Session) {
  function blockReason(device: DeviceBasic, backend: SupportedCaptureBackend | null): string {
    return connectBlockReason({
      device,
      backend,
      busyActions: session.deviceActionBusy(),
      serviceActive: session.service().active,
      daemonVersion: session.daemonVersion(),
    });
  }

  // A detected card does not prove that the streamer can load the EVDI
  // library, so a failed or unavailable check must block the start.
  async function requireEvdi(): Promise<void> {
    let doctor: VirtualDoctor;
    try {
      doctor = await api.getEvdiDepsDoctor();
    } catch (err) {
      throw new Error(`Could not check the virtual display driver: ${err instanceof Error ? err.message : String(err)}`);
    }
    if (!doctor.ok) throw new Error(`The virtual display driver needs setup: ${doctor.message}`);
  }

  function refuse(serial: string, error: string): DeviceActionResult {
    session.setDeviceActionError(serial, error);
    return { ok: false, serial, action: "connect", state: "failed", error };
  }

  async function start(serial: string, use: SessionUse, options: SessionOptions): Promise<DeviceActionResult> {
    if (session.deviceSnapshotStale()) return refuse(serial, STALE);
    // Always the current entry, never the one the card was drawn with.
    const device = session.devices().find((item) => item.serial === serial);
    if (!device) return refuse(serial, GONE);
    const backend = resolveUseBackend(use, options, session.hostProbe());
    const blocked = blockReason(device, backend);
    if (blocked || !backend) return refuse(serial, blocked);

    let profiles: TrainedProfile[] = [];
    const result = await session.connectDevice(
      device,
      use === "mirror" ? "duplicate" : "virtual_monitor",
      () => buildSessionConfig(use, options, device, backend, profiles),
      async () => {
        if (backend === "evdi") await requireEvdi();
        if (options.quality === "profile") profiles = await api.listTrainedProfiles(backend);
      },
    );
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return result;
  }

  function eligible(): DeviceBasic[] {
    const probe = session.hostProbe();
    const backend = resolveSupportedBackend("evdi", probe) ?? resolveExtendBackend("auto", probe);
    return session.devices().filter((device) => blockReason(device, backend) === "");
  }

  // Each device starts with the size, format and quality chosen for it, as Start does.
  async function startAll(optionsOf: (serial: string) => SessionOptions): Promise<StartAllResult> {
    const result: StartAllResult = { started: 0, skipped: 0, failed: 0, reason: "" };
    if (session.deviceSnapshotStale()) return { ...result, reason: STALE };
    const targets = eligible().map((device) => device.serial);
    const decision = decideAutoConnectBackend(session.hostProbe(), targets.length);
    if (!decision.backend) return { ...result, reason: decision.reason };
    const backend = decision.backend;
    if (backend === "evdi") {
      try {
        await requireEvdi();
      } catch (err) {
        return { ...result, reason: err instanceof Error ? err.message : String(err) };
      }
    }
    let profiles: TrainedProfile[] = [];
    let profilesReason = "";
    if (targets.some((serial) => optionsOf(serial).quality === "profile")) {
      try {
        profiles = await api.listTrainedProfiles(backend);
      } catch (err) {
        profilesReason = `Could not read the saved profiles: ${err instanceof Error ? err.message : String(err)}`;
      }
    }
    for (const serial of targets) {
      // The previous start can take seconds. Look again before each one, so an
      // unplugged or updated device is not started from an old entry.
      await session.refreshSnapshot({ silent: true, forceDevices: true });
      const device = session.devices().find((item) => item.serial === serial);
      if (session.deviceSnapshotStale() || !device
        || resolveExtendBackend(backend, session.hostProbe()) !== backend
        || blockReason(device, backend)) {
        result.skipped += 1;
        continue;
      }
      const options = optionsOf(serial);
      let config: ConnectSessionConfig;
      try {
        if (profilesReason && options.quality === "profile") throw new Error(profilesReason);
        config = buildSessionConfig("extend", options, device, backend, profiles);
      } catch (err) {
        // Only this device fails; its card says why.
        refuse(serial, err instanceof Error ? err.message : String(err));
        result.failed += 1;
        continue;
      }
      const outcome = await session.connectDevice(device, "virtual_monitor", config);
      if (outcome.ok) result.started += 1;
      else result.failed += 1;
    }
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return result;
  }

  return { start, startAll, eligible };
}
