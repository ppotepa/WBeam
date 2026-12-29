import { createSignal } from "solid-js";
import type { VirtualDepsInstallStatus, VirtualDoctor } from "../types";
import type { HostApiManager } from "./hostApiManager";

type Api = Pick<HostApiManager, "getEvdiDepsDoctor" | "startVirtualDepsInstall" | "getVirtualDepsInstallStatus">;

const POLL_MS = 600;

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

// Checks and installs the EVDI driver. The legacy X11 doctor is never used.
export function createEvdiSetup(api: Api, hooks: { onInstalled: () => void }) {
  const [doctor, setDoctor] = createSignal<VirtualDoctor | null>(null);
  const [checking, setChecking] = createSignal(false);
  const [install, setInstall] = createSignal<VirtualDepsInstallStatus | null>(null);
  let checkId = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let generation = 0;

  const installing = () => install()?.running === true;

  async function check(): Promise<void> {
    const id = ++checkId;
    setChecking(true);
    try {
      const next = await api.getEvdiDepsDoctor();
      if (id === checkId) setDoctor(next);
    } catch (err) {
      if (id !== checkId) return;
      setDoctor({
        ok: false, message: `The check failed: ${message(err)}`, actionable: false,
        hostBackend: "evdi", resolver: "evdi_kernel", missingDeps: [],
        installHint: "Check the installed EVDI diagnostic scripts and logs.",
      });
    } finally {
      if (id === checkId) setChecking(false);
    }
  }

  function stopPolling(): void {
    generation += 1;
    if (timer !== null) clearTimeout(timer);
    timer = null;
  }

  function finish(success: boolean, text: string): void {
    stopPolling();
    setInstall({ running: false, done: true, success, message: text, logs: install()?.logs ?? [] });
  }

  async function poll(current: number): Promise<void> {
    let status: VirtualDepsInstallStatus;
    try {
      status = await api.getVirtualDepsInstallStatus();
    } catch (err) {
      // The installer may still be running, so its result is not known.
      if (current === generation) finish(false, `Lost contact with the installer, so its result is unknown: ${message(err)}`);
      return;
    }
    // Answers that belong to an earlier attempt are ignored.
    if (current !== generation) return;
    // "Not running" alone is not the end; only `done` is.
    setInstall({ ...status, running: !status.done });
    if (!status.done) {
      // Scheduling the next read here keeps at most one in flight.
      timer = setTimeout(() => void poll(current), POLL_MS);
      return;
    }
    stopPolling();
    await check();
    if (status.success) hooks.onInstalled();
  }

  async function runInstall(): Promise<void> {
    if (installing()) return;
    stopPolling();
    const current = generation;
    setInstall({ running: true, done: false, success: false, message: "Starting the installer.", logs: [] });
    try {
      await api.startVirtualDepsInstall();
    } catch (err) {
      if (current === generation) finish(false, `The installer did not start: ${message(err)}`);
      return;
    }
    if (current === generation) await poll(current);
  }

  return { doctor, checking, install, installing, check, runInstall, dispose: stopPolling };
}
