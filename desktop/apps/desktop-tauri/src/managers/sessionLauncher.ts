import { createSignal } from "solid-js";
import { t } from "../i18n";
import type { DeviceBasic, SessionUse, VirtualDoctor } from "../types";
import type { HostApiManager } from "./hostApiManager";
import type { createSessionManager, DeviceActionResult } from "./sessionManager";
import { decideAutoConnectBackend } from "./autoconnectPolicy";
import { resolveExtendBackend, resolveSupportedBackend, type SupportedCaptureBackend } from "./backendPolicy";
import { connectBlockReason, isSessionActive, otherWay } from "./deviceView";
import { buildSessionConfig, resolveUseBackend, type SessionOptions } from "./sessionOptions";

type Session = ReturnType<typeof createSessionManager>;
type Api = Pick<HostApiManager, "getEvdiDepsDoctor">;

export type StartAllResult = { started: string[]; skipped: number; failed: number; reason: string };

// A start by itself never puts the app on a device that lacks it.
export type StartHow = { automatic?: boolean; replace?: boolean };

const outdated = (device: DeviceBasic) => !device.apkInstalled || !device.apkMatchesDaemon;

// Every start goes through here: the card buttons and "Extend to all devices".
export function createSessionLauncher(api: Api, session: Session) {
  // The devices whose app only a replacement updates, with what was wanted of them.
  const [foreign, setForeign] = createSignal<Record<string, SessionUse>>({});

  function blockReason(device: DeviceBasic, backend: SupportedCaptureBackend | null, automatic = false): string {
    // A start installs or updates the app first, so that is no reason to refuse.
    const installs = outdated(device) && (device.apkInstalled || !automatic);
    const reason = connectBlockReason({
      device: installs ? { ...device, apkInstalled: true, apkMatchesDaemon: true } : device,
      backend,
      busyActions: session.deviceActionBusy(),
      serviceActive: session.service().active,
      daemonVersion: session.daemonVersion(),
    });
    if (reason) return reason;
    // What it installs has this program's version, which an older service refuses.
    const serviceOld = session.hostVersion() !== "" && session.hostVersion() !== session.daemonVersion();
    return installs && serviceOld ? t("block.serviceOld") : "";
  }

  // A detected card does not prove that the streamer can load the EVDI
  // library, so a failed or unavailable check must block the start.
  async function requireEvdi(): Promise<void> {
    let doctor: VirtualDoctor;
    try {
      doctor = await api.getEvdiDepsDoctor();
    } catch (err) {
      throw new Error(t("driver.cantCheck", { detail: err instanceof Error ? err.message : String(err) }));
    }
    if (!doctor.ok) throw new Error(t("driver.needsSetup", { detail: doctor.message }));
  }

  function refuse(serial: string, error: string): DeviceActionResult {
    session.setDeviceActionError(serial, error);
    return { ok: false, serial, action: "connect", state: "failed", error };
  }

  // The same device already has a picture the other way.
  function shownElsewhere(device: DeviceBasic): boolean {
    const other = otherWay(device, session.devices());
    return other !== undefined && isSessionActive(other.streamState);
  }

  function canStartByItself(device: DeviceBasic, use: SessionUse, options: SessionOptions): boolean {
    return !shownElsewhere(device) && blockReason(device, resolveUseBackend(use, options, session.hostProbe()), true) === "";
  }

  function offer(serial: string, use?: SessionUse): void {
    setForeign((prev) => {
      const next = { ...prev };
      if (use) next[serial] = use;
      else delete next[serial];
      return next;
    });
  }

  async function start(
    serial: string, use: SessionUse, options: SessionOptions, how: StartHow = {},
  ): Promise<DeviceActionResult> {
    if (session.deviceSnapshotStale()) return refuse(serial, t("block.listStale"));
    // Always the current entry, never the one the card was drawn with.
    const device = session.devices().find((item) => item.serial === serial);
    if (!device) return refuse(serial, t("block.gone"));
    const backend = resolveUseBackend(use, options, session.hostProbe());
    const blocked = blockReason(device, backend, how.automatic);
    if (blocked || !backend) return refuse(serial, blocked);
    offer(serial);

    const result = await session.connectDevice(
      device,
      use === "mirror" ? "duplicate" : "virtual_monitor",
      () => buildSessionConfig(use, options, device, backend, session.hostProbe().monitors),
      async () => {
        if (backend === "evdi") await requireEvdi();
      },
      how.replace ? "replace" : outdated(device) ? "install" : undefined,
    );
    if (!result.ok && result.foreignApp) offer(serial, use);
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return result;
  }

  function eligible(): DeviceBasic[] {
    const probe = session.hostProbe();
    const backend = resolveSupportedBackend("evdi", probe) ?? resolveExtendBackend("auto", probe);
    const free = session.devices().filter((device) => blockReason(device, backend) === "" && !shownElsewhere(device));
    // One picture for each device, and over the cable if both ways are free.
    return free.filter((device) => {
      const other = otherWay(device, free);
      return !other || Boolean(device.usbState);
    });
  }

  // Each device starts with the size, format and quality chosen for it, as Start does.
  async function startAll(optionsOf: (serial: string) => SessionOptions): Promise<StartAllResult> {
    const result: StartAllResult = { started: [], skipped: 0, failed: 0, reason: "" };
    if (session.deviceSnapshotStale()) return { ...result, reason: t("block.listStale") };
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
      const config = buildSessionConfig("extend", optionsOf(serial), device, backend);
      const outcome = await session.connectDevice(
        device, "virtual_monitor", config, undefined, outdated(device) ? "install" : undefined,
      );
      if (outcome.ok) result.started.push(serial);
      else {
        result.failed += 1;
        if (outcome.foreignApp) offer(serial, "extend");
      }
    }
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return result;
  }

    // Once the app is in order, by whatever means, there is nothing left to replace.
  function replaceable(serial: string): SessionUse | undefined {
    const device = session.devices().find((item) => item.serial === serial);
    return device && outdated(device) ? foreign()[serial] : undefined;
  }

  return { start, startAll, eligible, canStartByItself, replaceable };
}
