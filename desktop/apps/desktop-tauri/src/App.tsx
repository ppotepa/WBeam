import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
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
import { language, t } from "./i18n";
import { decideAutoConnectBackend } from "./managers/autoconnectPolicy";
import { lookForRelease } from "./managers/releaseNotice";
import {
  driverWanted, mirrorBackend, mirrorsSilently, resolveExtendBackend,
} from "./managers/backendPolicy";
import { describeDevice, isSessionActive, otherWay, type DeviceActionKind } from "./managers/deviceView";
import { createEvdiSetup } from "./managers/evdiSetup";
import { createFileTransfers } from "./managers/fileTransfer";
import { HostApiManager } from "./managers/hostApiManager";
import { createPollingLoop } from "./managers/pollingLoop";
import { createSessionLauncher, type StartHow } from "./managers/sessionLauncher";
import { loadFlag, saveFlag } from "./managers/panelSettings";
import { createSessionManager } from "./managers/sessionManager";
import { createServiceUpkeep } from "./managers/serviceUpkeep";
import {
  anyStartsByItself, isDefaultOptions, loadSessionOptions, resolveUseBackend, saveSessionOptions, startHint,
  startsByItself, type SessionOptions,
} from "./managers/sessionOptions";
import { createStreamWatch } from "./managers/streamWatch";
import { forgetDevice, loadKnownDevices, rememberDevices, type KnownDevice } from "./managers/wifiMemory";
import type { DeviceBasic, NewRelease, SessionUse } from "./types";

const POLL_MS = 1200;
// Nobody sees a hidden window; it only has to notice what comes and goes.
const HIDDEN_POLL_MS = 5000;

export default function App() {
  const api = new HostApiManager();
  const session = createSessionManager(api);
  const launcher = createSessionLauncher(api, session);
  const evdi = createEvdiSetup(api, {
    onInstalled: () => void session.refreshSnapshot({ silent: true, forceDevices: true }),
  });
  const [hostName, setHostName] = createSignal("");
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [wirelessOpen, setWirelessOpen] = createSignal(false);
  const [optionsFor, setOptionsFor] = createSignal<string | null>(null);
  const [options, setOptions] = createSignal<Record<string, SessionOptions>>({});
  const [startingAll, setStartingAll] = createSignal(false);
  const [startAllNote, setStartAllNote] = createSignal("");
  const [background, setBackground] = createSignal(loadFlag("background"));
  const watch = createStreamWatch();
  const files = createFileTransfers(api);
  const upkeep = createServiceUpkeep(() => session.upgradeService());
  const [known, setKnown] = createSignal(loadKnownDevices());
  const [releaseCheck, setReleaseCheck] = createSignal(loadFlag("releaseCheck"));
  const [newRelease, setNewRelease] = createSignal<NewRelease | null>(null);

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
  const canMirror = () => mirrorBackend(session.hostProbe()) !== null;
  // KDE adds a display by itself, once it has seen that WayBeam may ask it to.
  const kdeNotReady = () => {
    const probe = session.hostProbe();
    return probe.reachable && probe.supported && probe.desktop === "kde" && !probe.availableBackends.includes("kde");
  };
  const upgradeAvailable = () => session.service().active
    && session.daemonVersion().length > 0
    && session.hostVersion().length > 0
    && session.daemonVersion() !== session.hostVersion();
  const mismatch = () => upgradeAvailable() ? `${session.daemonVersion()}|${session.hostVersion()}` : "";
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
    const started = session.startedSession(device);
    const backend = started?.backend;
    return describeDevice({
      device,
      // Without its port it is no use, and a restart in Settings would not help.
      serviceActive: session.service().active && !session.service().portTaken,
      daemonVersion: session.daemonVersion(),
      // Either way of capturing is enough for the card to offer a start.
      backend: resolveUseBackend("extend", optionsOf(device.serial), session.hostProbe())
        ?? resolveUseBackend("mirror", optionsOf(device.serial), session.hostProbe()),
      startingBackend: backend && backend !== "auto" ? backend : null,
      slowStart: session.slowStarts().includes(device.serial),
      // A panel that was closed in between still knows what it started last.
      use: started
        ? (started.displayMode === "duplicate" ? "mirror" : "extend")
        : optionsOf(device.serial).lastUse,
      pending: pendingAction(device.serial),
      stats: session.streamStats()[device.serial],
    });
  }

  function keepOptions(key: string, next: SessionOptions): void {
    setOptions((prev) => ({ ...prev, [key]: next }));
    saveSessionOptions(key, next);
  }

  function saveOptions(serial: string, next: SessionOptions): void {
    // "Start when it is connected" begins with the next connection.
    const device = findDevice(serial);
    if (device) watch.started(device.deviceId);
    keepOptions(optionsKey(serial), next);
    setOptionsFor(null);
  }

  function rememberUse(serial: string, lastUse: SessionUse): void {
    if (optionsOf(serial).lastUse !== lastUse) keepOptions(optionsKey(serial), { ...optionsOf(serial), lastUse });
  }

  async function start(serial: string, use: SessionUse, how?: StartHow): Promise<void> {
    const device = findDevice(serial);
    if (device) watch.started(device.deviceId);
    const result = await launcher.start(serial, use, optionsOf(serial), how);
    if (result.ok) rememberUse(serial, use);
    else await api.notify(t("notify.failed", { name: device?.model ?? serial }), result.error ?? "");
  }

  // Offered when the app on the device is somebody else's; it goes on to what was wanted.
  function replaceStart(serial: string): (() => void) | undefined {
    const use = launcher.replaceable(serial);
    return use && (() => void start(serial, use, { replace: true }));
  }

  function stop(device: DeviceBasic): void {
    watch.stopped(device.deviceId);
    void session.disconnectDevice(device);
  }

  async function keepRunning(on: boolean): Promise<void> {
    saveFlag("background", on);
    setBackground(on);
    await api.setBackground(on);
    // Starting at login would only open a window nobody asked for.
    if (!on) await api.setStartAtLogin(false);
  }

  // Installing and starting is one decision for the user.
  async function turnServiceOn(): Promise<void> {
    if (!session.service().installed) await session.callServiceAction("service_install");
    if (session.service().installed && !session.service().active) await session.callServiceAction("service_start");
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    // The pressed button is gone with the set-up; go on with what came instead.
    if (document.activeElement === document.body) {
      document.querySelector<HTMLElement>(".devices li, .guide button")?.focus();
    }
  }

  async function extendToAll(): Promise<void> {
    if (startingAll()) return;
    setStartingAll(true);
    setStartAllNote("");
    const targets = eligible();
    for (const device of targets) watch.started(device.deviceId);
    try {
      const result = await launcher.startAll(optionsOf);
      for (const serial of result.started) rememberUse(serial, "extend");
      if (result.reason) setStartAllNote(result.reason);
      else if (result.failed + result.skipped > 0) {
        const { failed, skipped } = result;
        setStartAllNote(t("app.startAllResult", { started: result.started.length, failed, skipped }));
      }
    } finally {
      setStartingAll(false);
    }
  }

  async function wireless<T>(work: () => Promise<T>): Promise<T> {
    const answer = await work();
    await session.refreshSnapshot({ silent: true, forceDevices: true });
    return answer;
  }

  createEffect(() => {
    const ready = !session.loading() && !session.deviceSnapshotStale() && !session.serviceBusy()
      && session.deviceActionBusy().length === 0;
    void upkeep.look(mismatch(), streamsActive(), ready);
  });

  createEffect(() => {
    const devices = session.devices();
    if (session.deviceSnapshotStale() || session.deviceActionBusy().length > 0) return;
    // A start would keep the old service from being restarted.
    if (upkeep.busy() || (mismatch() && !upkeep.asks(mismatch(), streamsActive()))) return;
    const seen = watch.look(
      devices,
      (device) => startsByItself(optionsOf(device.serial), session.hostProbe()),
      (device) => session.hostProbe().reachable
        && launcher.canStartByItself(device, optionsOf(device.serial).lastUse, optionsOf(device.serial)),
    );
    for (const name of seen.ended) void api.notify(t("notify.ended", { name }), "");
    for (const device of seen.prepare) void api.preparePorts(device);
    for (const device of seen.connect) void session.connectUsb(device);
    if (seen.start) void start(seen.start.serial, optionsOf(seen.start.serial).lastUse, { automatic: true });
  });

  createEffect(() => setKnown(rememberDevices(session.devices())));

  async function forget(device: KnownDevice): Promise<void> {
    // Still connected, it would be remembered again at once.
    const connected = session.devices().find((item) => item.deviceId === device.id && item.serial === device.serial);
    if (connected) await wireless(() => api.disconnectWireless(connected.serial));
    setKnown(forgetDevice(device.id));
  }

  function tellReleases(on: boolean): void {
    saveFlag("releaseCheck", on);
    setReleaseCheck(on);
  }

  // Asked when the user wants to know, and again when Settings open; the
  // native side asks GitHub only once a day.
  createEffect(() => {
    settingsOpen();
    void lookForRelease(releaseCheck, () => api.newerRelease(), setNewRelease);
  });

  // What only the panel knows. The file is in English, for whoever reads it.
  function writeReport(): Promise<string> {
    const probe = session.hostProbe();
    const errors = [
      session.error(), session.refreshError(), evdi.doctor()?.message ?? "",
      ...Object.values(session.deviceActionErrors()),
      ...Object.values(session.streamStats()).map((stats) => stats?.lastError ?? ""),
    ].filter(Boolean);
    const details = [
      `expected app version ${session.hostVersion()}`,
      `service version ${session.daemonVersion()}`,
      `ways to capture ${probe.availableBackends.join(", ")}`,
      `devices ${session.devices().map((d) => `${d.model} (API ${d.apiLevel}, app ${d.apkVersion}, ${d.streamState})`).join("; ")}`,
      "last errors:",
      ...errors,
    ].join("\n");
    const hide = [
      // The log names a device without USB debugging with and without "usb:".
      ...session.devices().flatMap((d) => [d.serial, d.deviceId, d.serial.replace(/^usb:/, "")]),
      ...session.unreadyDevices().map((d) => d.serial),
      ...known().flatMap((d) => [d.serial, d.id]),
    ];
    return api.writeProblemReport(details, hide);
  }

  // Screen readers choose their voice by this.
  createEffect(() => { document.documentElement.lang = language(); });

  onMount(() => {
    let disposed = false;
    const poller = createPollingLoop({
      delayMs: () => document.hidden ? HIDDEN_POLL_MS : POLL_MS,
      // A hidden window keeps looking when something waits for it.
      shouldPoll: () => (!document.hidden || background() || anyStartsByItself(session.hostProbe()))
        && session.deviceActionBusy().length === 0
        && !session.refreshInFlight(),
      // Hidden, the waits are already long, so every look includes the devices.
      work: () => session.refreshSnapshot({ silent: true, forceDevices: document.hidden }),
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

    const cardAt = (at: { x: number; y: number }) =>
      document.elementFromPoint(at.x, at.y)?.closest<HTMLElement>("[data-serial]")?.dataset.serial;
    // Under an open dialog a drop has no place to go.
    // Sending files needs adb.
    const takesFiles = () => serials().filter((serial) => !findDevice(serial)?.usbState);
    const stopDrops = api.onFileDrop((drag) => void files.drag(drag, cardAt, document.querySelector("dialog[open]") ? [] : takesFiles()))
      .catch((err: unknown) => console.warn(err));
    onCleanup(() => void stopDrops.then((stop) => stop?.()));

    void api.setBackground(background()).catch((err) => console.warn(err));
    void (async () => {
      try {
        const name = await api.getHostName();
        if (disposed) return;
        if (name) setHostName(name);
      } catch {
        // The subtitle then leaves the computer's name out.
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
          <p>{hostName() ? t("app.subtitle", { host: hostName() }) : t("app.subtitleUnknown")}</p>
        </div>
        <button
          class="btn quiet icon" onClick={() => void session.refreshSnapshot()} disabled={session.refreshing()}
          aria-label={t("app.refresh")} title={t("app.refresh")}
        >
          <RefreshCw size={18} class={session.refreshing() ? "spinning" : ""} />
        </button>
        <button class="btn quiet icon" onClick={() => setSettingsOpen(true)} aria-label={t("app.settings")} title={t("app.settings")}>
          <Settings size={18} />
        </button>
      </header>

      <div class="content">
        <Show when={session.error()}>
          <p class="notice bad" role="alert">{session.error()}</p>
        </Show>
        <Show when={session.refreshError()}>
          <div class="notice warn" role="status">
            <strong>{t("app.listStale")}</strong>
            <p>{session.refreshError()}</p>
          </div>
        </Show>

        <Show
          when={!session.loading()}
          fallback={<p class="loading" role="status"><Loader2 size={18} class="spinning" /> {t("app.looking")}</p>}
        >
          {/* The service restarts for ever then, which systemd calls running. */}
          <Show when={session.service().portTaken}>
            {(port) => (
              <section class="setup" aria-labelledby="port-title">
                <h2 id="port-title">{t("app.portTitle")}</h2>
                <p>{t("app.portText", { port: port() })}</p>
                <p>{t("app.portOther")}</p>
                <pre class="path">{"WBEAM_CONTROL_PORT=5101\nWBEAM_STREAM_PORT=5100"}</pre>
                <button class="btn wide" disabled={session.serviceBusy()} onClick={() => void session.upgradeService()}>
                  <Show when={session.serviceBusy()}><Loader2 size={17} class="spinning" /></Show>
                  {t("app.portRetry")}
                </button>
              </section>
            )}
          </Show>

          <Show when={!session.service().active && !session.service().portTaken}>
            <section class="setup" aria-labelledby="service-title">
              <h2 id="service-title">
                {t(session.service().installed ? "app.switchedOff" : "app.setUp")}
              </h2>
              <Show
                when={session.service().available}
                fallback={<p>{t("app.noSystemd")}</p>}
              >
                <p>{t("app.serviceWhat")}</p>
                <button class="btn primary wide" disabled={session.serviceBusy()} onClick={() => void turnServiceOn()}>
                  <Show when={session.serviceBusy()} fallback={<Power size={17} />}><Loader2 size={17} class="spinning" /></Show>
                  {t(session.service().installed ? "app.turnOn" : "app.installAndTurnOn")}
                </button>
              </Show>
            </section>
          </Show>

          <Show when={upkeep.busy()}>
            <p class="loading" role="status"><Loader2 size={18} class="spinning" /> {t("app.upgrading")}</p>
          </Show>
          <Show when={upkeep.asks(mismatch(), streamsActive())}>
            <section class="setup" aria-labelledby="upgrade-title">
              <h2 id="upgrade-title">{t("app.upgradeTitle")}</h2>
              <p>{t("app.upgradeText")}</p>
              <button class="btn primary wide" disabled={session.serviceBusy()} onClick={() => void session.upgradeService()}>
                <Show when={session.serviceBusy()}><Loader2 size={17} class="spinning" /></Show>
                {t("app.upgrade")}
              </button>
            </section>
          </Show>

          <Show when={session.service().active && session.hostProbe().reachable && !session.hostProbe().supported}>
            <section class="setup" aria-labelledby="session-title">
              <h2 id="session-title">{t("app.sessionTitle")}</h2>
              <p>{t("app.sessionText")}</p>
            </section>
          </Show>

          <Show when={session.service().active && kdeNotReady()}>
            <section class="setup" aria-labelledby="kde-title">
              <h2 id="kde-title">{t("app.kdeTitle")}</h2>
              <p>{t("app.kdeText")}</p>
            </section>
          </Show>

          <Show when={session.service().active && session.hostProbe().reachable && session.hostProbe().supported && !canExtend()}>
            <section class="setup" aria-labelledby="capture-title">
              <h2 id="capture-title">{t("app.captureTitle")}</h2>
              <p>{t(canMirror() ? "app.captureMirrorOnly" : "app.captureNone")}</p>
              <button class="btn wide" classList={{ primary: !kdeNotReady() }} onClick={() => setSettingsOpen(true)}>
                <MonitorUp size={17} /> {t("app.captureSetUp")}
              </button>
            </section>
          </Show>

          <UnreadyDevices devices={session.unreadyDevices()} />

          <Show
            when={serials().length > 0}
            fallback={(
              <ConnectGuide
                waiting={session.unreadyDevices().length === 0}
                onWireless={() => setWirelessOpen(true)}
                onReleases={() => void api.openReleasePage()}
              />
            )}
          >
            <Show when={eligible().length > 1}>
              <Show
                when={!manyBlocked()}
                fallback={<p class="hint">{t("app.manyBlocked")}</p>}
              >
                <button class="btn wide" disabled={startingAll()} onClick={() => void extendToAll()}>
                  <Show when={startingAll()} fallback={<MonitorUp size={17} />}><Loader2 size={17} class="spinning" /></Show>
                  {t("app.extendAll", { count: eligible().length })}
                </button>
              </Show>
            </Show>
            <Show when={startAllNote()}><p class="notice warn" role="status">{startAllNote()}</p></Show>

            <ul class="devices" aria-label={t("app.devices")}>
              <For each={serials()}>
                {(serial) => (
                  <Show when={findDevice(serial)}>
                    {(device) => {
                      const extendBackend = () => resolveUseBackend("extend", optionsOf(serial), session.hostProbe());
                      const alsoBy = () => {
                        const other = otherWay(device(), session.devices());
                        return other && (other.usbState ? "cable" : "wifi");
                      };
                      return (
                        <DeviceCard
                          device={device()}
                          view={viewOf(device())}
                          error={session.deviceActionErrors()[serial] ?? ""}
                          canExtend={extendBackend() !== null}
                          canMirror={canMirror()}
                          needsLogin={kdeNotReady()}
                          mirrorAsks={!mirrorsSilently(session.hostProbe())}
                          startHint={startHint(device(), optionsOf(serial), extendBackend(), session.hostProbe())}
                          customOptions={!isDefaultOptions(optionsOf(serial))}
                          alsoBy={alsoBy()}
                          onReplace={replaceStart(serial)}
                          onStart={(use) => void start(serial, use)}
                          onStop={() => stop(device())}
                          onConnect={() => void session.connectUsb(device())}
                          onReleases={() => void api.openReleasePage()}
                          onOptions={() => setOptionsFor(serial)}
                          transfer={files.transfers()[serial]}
                          dropping={files.dropOn() === serial}
                          onSendFile={() => void files.pick(serial)}
                          onCancelSend={() => files.cancel(serial)}
                          onDismissSend={() => files.dismiss(serial)}
                        />
                      );
                    }}
                  </Show>
                )}
              </For>
            </ul>
            <button class="btn quiet add" onClick={() => setWirelessOpen(true)}><Plus size={17} /> {t("app.addWireless")}</button>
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
                onSave={(next) => saveOptions(serial, next)}
                onClose={() => setOptionsFor(null)}
              />
            )}
          </Show>
        )}
      </Show>
      <Show when={wirelessOpen()}>
        <WirelessDialog
          devices={session.devices()}
          known={known()}
          onSearch={() => api.findWireless()}
          onQr={() => api.pairingQr()}
          onPairQr={(address, password) => wireless(() => api.pairQr(address, password))}
          onForget={forget}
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
          driver={driverWanted(session.hostProbe(), session.devices().length) || evdi.install() !== null}
          onReport={writeReport}
          releases={{ on: releaseCheck(), newer: newRelease(), tell: tellReleases, open: () => void api.openReleasePage() }}
          background={{
            on: background(),
            keepRunning,
            startsAtLogin: () => api.startAtLogin(),
            startAtLogin: (on) => api.setStartAtLogin(on),
          }}
          probe={session.hostProbe()}
          panelVersion={session.hostVersion()}
          serviceVersion={session.daemonVersion()}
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
