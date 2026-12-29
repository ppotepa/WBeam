import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Loader2 from "lucide-solid/icons/loader-2";
import MonitorUp from "lucide-solid/icons/monitor-up";
import Plus from "lucide-solid/icons/plus";
import Power from "lucide-solid/icons/power";
import RefreshCw from "lucide-solid/icons/refresh-cw";
import Settings from "lucide-solid/icons/settings";
import { APP_NAME } from "./config/branding";
import { ConnectGuide, UnreadyDevices } from "./components/ConnectGuide";
import { DeviceCard } from "./components/DeviceCard";
import { OptionsDialog } from "./components/OptionsDialog";
import { ServiceControls } from "./components/ServiceControls";
import { SettingsDialog } from "./components/SettingsDialog";
import { WirelessDialog } from "./components/WirelessDialog";
import { decideAutoConnectBackend } from "./managers/autoconnectPolicy";
import { resolveExtendBackend, resolveSupportedBackend, type SupportedCaptureBackend } from "./managers/backendPolicy";
import { describeDevice, isSessionActive, type DeviceActionKind } from "./managers/deviceView";
import { createEvdiSetup } from "./managers/evdiSetup";
import { HostApiManager } from "./managers/hostApiManager";
import { createPollingLoop } from "./managers/pollingLoop";
import { createSessionLauncher } from "./managers/sessionLauncher";
import { createSessionManager } from "./managers/sessionManager";
import {
  isDefaultOptions, loadSessionOptions, resolveUseBackend, saveSessionOptions, touchProblem, type SessionOptions,
} from "./managers/sessionOptions";
import { safeUiText } from "./managers/uiText";
import type { DeviceBasic, SessionUse } from "./types";

const POLL_MS = 1200;

export default function App() {
  const api = new HostApiManager();
  const session = createSessionManager(api);
  const launcher = createSessionLauncher(api, session);
  const evdi = createEvdiSetup(api, {
    onInstalled: () => void session.refreshSnapshot({ silent: true, forceDevices: true }),
  });
  const [hostName, setHostName] = createSignal("this computer");
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [wirelessOpen, setWirelessOpen] = createSignal(false);
  const [optionsFor, setOptionsFor] = createSignal<string | null>(null);
  const [options, setOptions] = createSignal<Record<string, SessionOptions>>({});
  const [startingAll, setStartingAll] = createSignal(false);
  const [startAllNote, setStartAllNote] = createSignal("");

  // Cards are keyed by serial. New battery or stream values update a card in
  // place instead of rebuilding it, which would drop keyboard focus.
  const serials = createMemo(() => session.devices().map((device) => device.serial), [], {
    equals: (a, b) => a.length === b.length && a.every((serial, i) => serial === b[i]),
  });
  const findDevice = (serial: string) => session.devices().find((device) => device.serial === serial);
  // Options belong to the device, not to the cable or Wi-Fi connection in use.
  const optionsKey = (serial: string) => findDevice(serial)?.deviceId ?? serial;
  const optionsOf = (serial: string) => options()[optionsKey(serial)] ?? loadSessionOptions(optionsKey(serial));
  const streamsActive = () => session.devices().some((device) => isSessionActive(device.streamState));
  const canExtend = () => resolveExtendBackend("auto", session.hostProbe()) !== null;
  const canMirror = () => resolveSupportedBackend("wayland_portal", session.hostProbe()) !== null;
  const upgradeAvailable = () => session.service().active
    && session.daemonVersion().length > 0
    && session.hostVersion().length > 0
    && session.daemonVersion() !== session.hostVersion();
  const eligible = () => launcher.eligible();
  const manyBlocked = () => eligible().length > 1
    && decideAutoConnectBackend(session.hostProbe(), eligible().length).backend === null;

  // An unplugged device closes its options instead of reopening them later.
  createEffect(() => {
    const serial = optionsFor();
    if (serial && !findDevice(serial)) setOptionsFor(null);
  });

  function pendingAction(serial: string): DeviceActionKind | null {
    const entry = session.deviceActionBusy().find((item) => item.startsWith(`${serial}:`));
    return entry ? entry.slice(serial.length + 1) as DeviceActionKind : null;
  }

  function viewOf(device: DeviceBasic) {
    const started = session.startedSessions()[device.serial];
    const backend = started?.backend;
    return describeDevice({
      device,
      serviceActive: session.service().active,
      daemonVersion: session.daemonVersion(),
      // Either way of capturing is enough for the card to offer a start.
      backend: resolveUseBackend("extend", optionsOf(device.serial), session.hostProbe())
        ?? resolveUseBackend("mirror", optionsOf(device.serial), session.hostProbe()),
      startingBackend: backend && backend !== "auto" ? backend : null,
      slowStart: session.slowStarts().includes(device.serial),
      use: started ? (started.displayMode === "duplicate" ? "mirror" : "extend") : null,
      pending: pendingAction(device.serial),
      stats: session.streamStats()[device.serial],
    });
  }

  function startHint(device: DeviceBasic, extendBackend: SupportedCaptureBackend | null): string {
    const hints: string[] = [];
    if (extendBackend === "wayland_portal") hints.push("Your desktop asks for permission before it starts.");
    if (extendBackend === null && canExtend()) hints.push("The way of extending chosen in Options can't add a display here.");
    const touch = optionsOf(device.serial).touch && !touchProblem(device, session.hostProbe());
    if (touch && extendBackend === "evdi") hints.push("Touching the device controls this computer.");
    else if (touch && canMirror()) hints.push("When you mirror, touching the device controls this computer.");
    return hints.join(" ");
  }

  function saveOptions(serial: string, next: SessionOptions): void {
    const key = optionsKey(serial);
    setOptions((prev) => ({ ...prev, [key]: next }));
    saveSessionOptions(key, next);
    setOptionsFor(null);
  }

  // Installing and starting is one decision for the user.
  async function turnServiceOn(): Promise<void> {
    if (!session.service().installed) await session.callServiceAction("service_install");
    if (session.service().installed && !session.service().active) await session.callServiceAction("service_start");
    await session.refreshSnapshot({ silent: true, forceDevices: true });
  }

  async function extendToAll(): Promise<void> {
    if (startingAll()) return;
    setStartingAll(true);
    setStartAllNote("");
    try {
      const result = await launcher.startAll(optionsOf);
      if (result.reason) setStartAllNote(result.reason);
      else if (result.failed + result.skipped > 0) {
        setStartAllNote(`${result.started} started, ${result.failed} failed, ${result.skipped} skipped. The cards below show why.`);
      }
    } finally {
      setStartingAll(false);
    }
  }

  async function wireless(work: () => Promise<string>): Promise<string> {
    const answer = await work();
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return answer;
  }

  onMount(() => {
    let disposed = false;
    const poller = createPollingLoop({
      delayMs: POLL_MS,
      shouldPoll: () => !document.hidden
        && session.deviceActionBusy().length === 0
        && !session.refreshInFlight(),
      work: () => session.refreshSnapshot({ silent: true, forceDevices: false }),
      onError: (err) => console.error("Background status refresh failed", err),
    });
    const refreshVisible = () => {
      if (disposed || document.hidden || session.deviceActionBusy().length > 0) return;
      void session.refreshSnapshot({ silent: true, forceDevices: true });
    };
    globalThis.addEventListener("focus", refreshVisible);
    document.addEventListener("visibilitychange", refreshVisible);
    // Registered synchronously, while Solid's owner is active.
    onCleanup(() => {
      disposed = true;
      poller.stop();
      globalThis.removeEventListener("focus", refreshVisible);
      document.removeEventListener("visibilitychange", refreshVisible);
      evdi.dispose();
    });

    void (async () => {
      try {
        const name = await api.getHostName();
        if (disposed) return;
        if (name) setHostName(name);
        await getCurrentWindow().setTitle(`${APP_NAME} - ${name}`);
      } catch {
        // The window title is optional.
      }
      if (disposed) return;
      await session.refreshSnapshot();
      if (!disposed) poller.start();
    })();
  });

  return (
    <main class="app">
      <header class="app-head">
        <div>
          <h1>{APP_NAME}</h1>
          <p>Android devices as displays for {hostName()}</p>
        </div>
        <button
          class="btn quiet icon" onClick={() => void session.refreshSnapshot()} disabled={session.refreshing()}
          aria-label="Refresh" title="Refresh"
        >
          <RefreshCw size={18} class={session.refreshing() ? "spinning" : ""} />
        </button>
        <button class="btn quiet icon" onClick={() => setSettingsOpen(true)} aria-label="Settings" title="Settings">
          <Settings size={18} />
        </button>
      </header>

      <div class="content">
        <Show when={session.error()}>
          <p class="notice bad" role="alert">{safeUiText(session.error())}</p>
        </Show>
        <Show when={session.refreshError()}>
          <div class="notice warn" role="status">
            <strong>The list below may be out of date</strong>
            <p>{safeUiText(session.refreshError())}</p>
          </div>
        </Show>

        <Show
          when={!session.loading()}
          fallback={<p class="loading" role="status"><Loader2 size={18} class="spinning" /> Looking for devices</p>}
        >
          <Show when={!session.service().active}>
            <section class="setup" aria-labelledby="service-title">
              <h2 id="service-title">
                {session.service().installed ? `${APP_NAME} is switched off` : `Set up ${APP_NAME} on this computer`}
              </h2>
              <Show
                when={session.service().available}
                fallback={<p>This session has no systemd user services, so the {APP_NAME} service can't run here.</p>}
              >
                <p>A background service sends your screen to your devices. It runs only for your user account.</p>
                <button class="btn primary wide" disabled={session.serviceBusy()} onClick={() => void turnServiceOn()}>
                  <Show when={session.serviceBusy()} fallback={<Power size={17} />}><Loader2 size={17} class="spinning" /></Show>
                  {session.service().installed ? "Turn on" : "Install and turn on"}
                </button>
              </Show>
            </section>
          </Show>

          <Show when={upgradeAvailable()}>
            <section class="setup" aria-labelledby="upgrade-title">
              <h2 id="upgrade-title">The service needs an update</h2>
              <p>It is from a different version ({session.daemonVersion()}) than this app ({session.hostVersion()}). Updating stops all pictures for a moment.</p>
              <button class="btn primary wide" disabled={session.serviceBusy()} onClick={() => void session.upgradeService()}>
                <Show when={session.serviceBusy()}><Loader2 size={17} class="spinning" /></Show>
                Update service
              </button>
            </section>
          </Show>

          <Show when={session.service().active && session.hostProbe().reachable && !canExtend()}>
            <section class="setup" aria-labelledby="capture-title">
              <h2 id="capture-title">Set up the virtual display</h2>
              <p>
                {canMirror()
                  ? `This desktop can only mirror a screen. To add one, ${APP_NAME} needs its display driver (EVDI).`
                  : `This desktop session can't share its screen, so ${APP_NAME} needs its display driver (EVDI).`}
              </p>
              <button class="btn primary wide" onClick={() => setSettingsOpen(true)}>
                <MonitorUp size={17} /> Set up the driver
              </button>
            </section>
          </Show>

          <UnreadyDevices devices={session.unreadyDevices()} />

          <Show
            when={serials().length > 0}
            fallback={<ConnectGuide waiting={session.unreadyDevices().length === 0} onWireless={() => setWirelessOpen(true)} />}
          >
            <Show when={eligible().length > 1}>
              <Show
                when={!manyBlocked()}
                fallback={<p class="hint">To use several devices at once, set up the virtual display driver in Settings.</p>}
              >
                <button class="btn wide" disabled={startingAll()} onClick={() => void extendToAll()}>
                  <Show when={startingAll()} fallback={<MonitorUp size={17} />}><Loader2 size={17} class="spinning" /></Show>
                  Extend to {eligible().length} devices at once
                </button>
              </Show>
            </Show>
            <Show when={startAllNote()}><p class="notice warn" role="status">{safeUiText(startAllNote())}</p></Show>

            <ul class="devices" aria-label="Connected devices">
              <For each={serials()}>
                {(serial) => (
                  <Show when={findDevice(serial)}>
                    {(device) => {
                      const extendBackend = () => resolveUseBackend("extend", optionsOf(serial), session.hostProbe());
                      const start = (use: SessionUse) => void launcher.start(serial, use, optionsOf(serial));
                      return (
                        <DeviceCard
                          device={device()}
                          view={viewOf(device())}
                          error={session.deviceActionErrors()[serial] ?? ""}
                          canExtend={extendBackend() !== null}
                          canMirror={canMirror()}
                          startHint={startHint(device(), extendBackend())}
                          customOptions={!isDefaultOptions(optionsOf(serial))}
                          onInstall={() => void session.installApp(device())}
                          onStart={start}
                          onStop={() => void session.disconnectDevice(device())}
                          onOptions={() => setOptionsFor(serial)}
                        />
                      );
                    }}
                  </Show>
                )}
              </For>
            </ul>
            <button class="btn quiet add" onClick={() => setWirelessOpen(true)}><Plus size={17} /> Add a device over Wi-Fi</button>
          </Show>
        </Show>
      </div>

      <Show when={optionsFor()} keyed>
        {(serial) => (
          <Show when={findDevice(serial)}>
            {(device) => (
              <OptionsDialog
                device={device()}
                initial={optionsOf(serial)}
                probe={session.hostProbe()}
                inUse={isSessionActive(device().streamState)}
                loadProfiles={(backend) => api.listTrainedProfiles(backend)}
                onSave={(next) => saveOptions(serial, next)}
                onClose={() => setOptionsFor(null)}
              />
            )}
          </Show>
        )}
      </Show>
      <Show when={wirelessOpen()}>
        <WirelessDialog
          onPair={(address, code) => wireless(() => api.pairDevice(address, code))}
          onConnect={(address) => wireless(() => api.connectWireless(address))}
          onClose={() => setWirelessOpen(false)}
        />
      </Show>
      <Show when={settingsOpen()}>
        <SettingsDialog
          setup={evdi}
          keyboard={{ read: () => api.screenKeyboard(), set: (on) => api.setScreenKeyboard(on) }}
          onAllowTouch={async () => {
            await api.allowTouch();
            await session.refreshSnapshot({ silent: true, forceDevices: false });
          }}
          streamsActive={streamsActive()}
          probe={session.hostProbe()}
          panelVersion={session.hostVersion()}
          serviceVersion={session.daemonVersion()}
          updatedAt={session.updatedAt()}
          error={session.error()}
          onClose={() => setSettingsOpen(false)}
          serviceControls={(
            <ServiceControls
              service={session.service()}
              busy={session.serviceBusy()}
              upgradeAvailable={upgradeAvailable()}
              onInstall={() => turnServiceOn()}
              onUpgrade={() => session.upgradeService()}
              onUninstall={() => session.callServiceAction("service_uninstall")}
              onStart={() => session.callServiceAction("service_start")}
              onStop={() => session.callServiceAction("service_stop")}
            />
          )}
        />
      </Show>
    </main>
  );
}
