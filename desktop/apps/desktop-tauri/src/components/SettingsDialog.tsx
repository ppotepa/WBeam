import { Show, createSignal, onMount, type JSX } from "solid-js";
import Loader2 from "lucide-solid/icons/loader-2";
import type { HostProbeBrief, NewRelease } from "../types";
import { ownBackend } from "../managers/backendPolicy";
import type { createEvdiSetup } from "../managers/evdiSetup";
import { captureLabel, isSupportedCaptureMode } from "../managers/uiText";
import { AccessibleDialog } from "./AccessibleDialog";
import { Disclosure } from "./Disclosure";
import { languageChoice, setLanguage, t, type LanguageChoice } from "../i18n";

type EvdiSetup = ReturnType<typeof createEvdiSetup>;

function EvdiSection(props: { readonly setup: EvdiSetup; readonly streamsActive: boolean }) {
  const doctor = () => props.setup.doctor();
  const install = () => props.setup.install();
  // Unset until the user chooses: the output of a failed installation is shown.
  const [outputOpen, setOutputOpen] = createSignal<boolean>();
  onMount(() => { if (!props.setup.installing()) void props.setup.check(); });
  return (
    <section class="setting">
      <h3>{t("driver.title")}</h3>
      <p class="hint">{t("driver.what")}</p>
      <Show when={!props.setup.checking() || doctor()} fallback={<p role="status">{t("driver.checking")}</p>}>
        <p class={doctor()?.ok ? "notice ok" : "notice warn"} role="status">
          {doctor()?.ok ? t("driver.ready") : doctor()?.message ?? t("driver.notChecked")}
        </p>
      </Show>
      <Show when={doctor() && !doctor()?.ok}>
        <Show when={doctor()?.installHint}><p class="hint">{doctor()?.installHint}</p></Show>
        <Show when={(doctor()?.missingDeps.length ?? 0) > 0}>
          <p class="hint">{t("driver.missing", { list: doctor()?.missingDeps.join(", ") ?? "" })}</p>
        </Show>
        <Show when={props.streamsActive}>
          <p class="notice warn">{t("driver.stopFirst")}</p>
        </Show>
      </Show>
      <Show when={install()}>
        {(status) => (
          <div role="status">
            <p class={`notice ${status().done ? (status().success ? "ok" : "bad") : ""}`}>
              <Show when={status().running}><Loader2 size={16} class="spinning" /> </Show>
              {status().done && status().success ? t("driver.installed") : status().message}
            </p>
            <Show when={status().running}><p class="hint">{t("driver.password")}</p></Show>
            <Show when={status().logs.length > 0}>
              <Disclosure
                class="driver-output" label={t("driver.output")}
                open={outputOpen() ?? (status().done && !status().success)} onToggle={setOutputOpen}
              >
                <pre class="log">{status().logs.join("\n")}</pre>
              </Disclosure>
            </Show>
          </div>
        )}
      </Show>
      <div class="row">
        <Show when={doctor() && !doctor()?.ok}>
          <button
            class="btn primary" onClick={() => void props.setup.runInstall()}
            disabled={props.setup.installing() || !doctor()?.actionable || props.streamsActive}
          >
            {t("driver.install")}
          </button>
        </Show>
        <button class="btn quiet" disabled={props.setup.checking() || props.setup.installing()} onClick={() => void props.setup.check()}>
          {t("driver.checkAgain")}
        </button>
      </div>
    </section>
  );
}

export type ScreenKeyboard = {
  readonly read: () => Promise<boolean>;
  readonly set: (on: boolean) => Promise<void>;
};

function KeyboardChoice(props: { readonly keyboard: ScreenKeyboard }) {
  // Unknown while GNOME has not answered, or has no such setting.
  const [on, setOn] = createSignal<boolean>();
  const [error, setError] = createSignal("");
  onMount(() => { props.keyboard.read().then(setOn, () => setOn(undefined)); });
  async function change(box: HTMLInputElement): Promise<void> {
    const wanted = box.checked;
    setError("");
    try {
      await props.keyboard.set(wanted);
      setOn(wanted);
    } catch (err) {
      box.checked = !wanted;
      setError(err instanceof Error ? err.message : String(err));
    }
  }
  return (
    <Show when={on() !== undefined}>
      <label class="choice">
        <input type="checkbox" checked={on()} onChange={(e) => void change(e.currentTarget)} />
        <span>
          <strong>{t("touch.keyboard")}</strong>
          <small>{t("touch.keyboardWhat")}</small>
        </span>
      </label>
      <Show when={error()}><p class="notice bad" role="alert">{error()}</p></Show>
    </Show>
  );
}

export type Background = {
  readonly on: boolean;
  readonly keepRunning: (on: boolean) => Promise<void>;
  readonly startsAtLogin: () => Promise<boolean>;
  readonly startAtLogin: (on: boolean) => Promise<void>;
};

function BackgroundSection(props: { readonly background: Background; readonly sway: boolean }) {
  const [login, setLogin] = createSignal(false);
  const [error, setError] = createSignal("");
  onMount(() => { props.background.startsAtLogin().then(setLogin, () => setLogin(false)); });
  async function change(box: HTMLInputElement, apply: (on: boolean) => Promise<void>): Promise<void> {
    const wanted = box.checked;
    setError("");
    try {
      await apply(wanted);
    } catch (err) {
      box.checked = !wanted;
      setError(err instanceof Error ? err.message : String(err));
    }
  }
  return (
    <section class="setting">
      <h3>{t("background.title")}</h3>
      <label class="choice">
        <input
          type="checkbox" checked={props.background.on}
          onChange={(e) => void change(e.currentTarget, async (on) => {
            await props.background.keepRunning(on);
            if (!on) setLogin(false);
          })}
        />
        <span><strong>{t("background.keep")}</strong><small>{t("background.keepWhat")}</small></span>
      </label>
      <Show when={props.background.on}>
        <label class="choice">
          <input
            type="checkbox" checked={login()}
            onChange={(e) => void change(e.currentTarget, async (on) => {
              await props.background.startAtLogin(on);
              setLogin(on);
            })}
          />
          <span>
            <strong>{t("background.login")}</strong>
            {/* Sway runs login entries only if its configuration says so. */}
            <small>{t("background.loginWhat")}{props.sway ? ` ${t("background.loginSway")}` : ""}</small>
          </span>
        </label>
      </Show>
      <Show when={error()}><p class="notice bad" role="alert">{error()}</p></Show>
    </section>
  );
}

export type Releases = {
  readonly on: boolean;
  // A newer release, if there is one.
  readonly newer: NewRelease | null;
  readonly open: () => void;
  readonly tell: (on: boolean) => void;
};

function ReleaseSection(props: { readonly releases: Releases }) {
  return (
    <section class="setting">
      <h3>{t("release.title")}</h3>
      <label class="choice">
        <input type="checkbox" checked={props.releases.on} onChange={(e) => props.releases.tell(e.currentTarget.checked)} />
        <span><strong>{t("release.tell")}</strong><small>{t("release.tellWhat")}</small></span>
      </label>
      <Show when={props.releases.newer}>
        {(newer) => (
          <div class="notice" role="status">
            <p>{t("release.newer", { version: newer().version })}</p>
            <Show when={newer().fromPackages} fallback={(
              <div class="row">
                <button class="btn" type="button" onClick={() => props.releases.open()}>{t("release.open")}</button>
              </div>
            )}>
              <p>{t("release.withSystem")}</p>
            </Show>
          </div>
        )}
      </Show>
    </section>
  );
}

function ReportSection(props: { readonly onReport: () => Promise<string> }) {
  const [busy, setBusy] = createSignal(false);
  const [saved, setSaved] = createSignal("");
  const [error, setError] = createSignal("");
  async function write(): Promise<void> {
    setBusy(true);
    setError("");
    try {
      setSaved(await props.onReport());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section class="setting">
      <h3>{t("report.title")}</h3>
      <p class="hint">{t("report.what")}</p>
      <Show when={saved()}><p class="notice ok path" role="status">{t("report.saved", { path: saved() })}</p></Show>
      <Show when={error()}><p class="notice bad" role="alert">{error()}</p></Show>
      <div class="row">
        <button class="btn" disabled={busy()} onClick={() => void write()}>
          <Show when={busy()}><Loader2 size={16} class="spinning" /></Show>
          {t("report.button")}
        </button>
      </div>
    </section>
  );
}

function TouchSection(props: {
  readonly state: HostProbeBrief["touch"];
  // The desktop has its own display, which takes touches without any permission.
  readonly own: boolean;
  // A display driver is there, which needs the permission for touch.
  readonly driver: boolean;
  readonly keyboard: ScreenKeyboard;
  readonly onAllow: () => Promise<void>;
}) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  async function allow(): Promise<void> {
    setBusy(true);
    setError("");
    try {
      await props.onAllow();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section class="setting">
      <h3>{t("touch.title")}</h3>
      <p class="hint">{t("touch.what")}</p>
      <Show when={props.state === "ready" || props.own}>
        <p class="notice ok" role="status">{t("driver.ready")}</p>
        {/* It is a setting of GNOME. */}
        <Show when={props.state !== "unsupported"}><KeyboardChoice keyboard={props.keyboard} /></Show>
      </Show>
      <Show when={props.state === "unsupported" && !props.own}>
        <p class="notice" role="status">{t("touch.gnomeOnly")}</p>
      </Show>
      {/* The desktop's own display takes touches without it; the pen and the driver don't. */}
      <Show when={props.state === "setup"}>
        <p class="hint">{t(!props.own ? "touch.pen" : props.driver ? "touch.penAndDriver" : "touch.penOwn")}</p>
        <p class="notice warn">{t("touch.permission")}</p>
        <Show when={error()}><p class="notice bad" role="alert">{error()}</p></Show>
        <Show when={busy()}><p class="hint" role="status">{t("touch.password")}</p></Show>
        <div class="row">
          <button class="btn" classList={{ primary: !props.own }} disabled={busy()} onClick={() => void allow()}>
            <Show when={busy()}><Loader2 size={16} class="spinning" /></Show>
            {t(props.own ? "touch.allowPen" : "touch.allow")}
          </button>
        </div>
      </Show>
    </section>
  );
}

export function SettingsDialog(props: {
  readonly serviceControls: JSX.Element;
  readonly setup: EvdiSetup;
  readonly streamsActive: boolean;
  readonly driver: boolean;
  readonly background: Background;
  readonly onReport: () => Promise<string>;
  readonly releases: Releases;
  readonly probe: HostProbeBrief;
  readonly panelVersion: string;
  readonly serviceVersion: string;
  readonly error: string;
  readonly keyboard: ScreenKeyboard;
  readonly onAllowTouch: () => Promise<void>;
  readonly onClose: () => void;
}) {
  const methods = () => props.probe.availableBackends.filter(isSupportedCaptureMode).map(captureLabel).join(", ") || t("capture.none");
  const desktop = () => `${props.probe.desktop}, ${props.probe.session}`;
  // Closing while the installer runs would hide its result.
  const close = () => { if (!props.setup.installing()) props.onClose(); };
  return (
    <AccessibleDialog label={t("settings.title")} onClose={close}>
      <div class="dialog">
        <h2>{t("settings.title")}</h2>
        {/* The first button stops the service, so the body takes the focus instead. */}
        <div class="dialog-body" tabindex="-1" data-initial-focus>
          <Show when={props.error}><p class="notice bad" role="alert">{props.error}</p></Show>
          {props.serviceControls}
          <Show when={props.driver}><EvdiSection setup={props.setup} streamsActive={props.streamsActive} /></Show>
          <Show when={props.probe.reachable}>
            <TouchSection
              state={props.probe.touch} own={ownBackend(props.probe) !== null}
              driver={props.probe.availableBackends.includes("evdi")}
              keyboard={props.keyboard} onAllow={props.onAllowTouch}
            />
          </Show>
          <BackgroundSection background={props.background} sway={props.probe.desktop === "sway"} />
          <section class="setting">
            <h3>{t("settings.language")}</h3>
            <div class="fields">
              <label>
                <select
                  id="language" aria-label={t("settings.language")} value={languageChoice()}
                  onChange={(e) => setLanguage(e.currentTarget.value as LanguageChoice)}
                >
                  <option value="auto">{t("settings.languageSystem")}</option>
                  <option value="en">English</option>
                  <option value="pl">Polski</option>
                </select>
              </label>
            </div>
          </section>
          <ReleaseSection releases={props.releases} />
          <ReportSection onReport={props.onReport} />
          <section class="setting">
            <h3>{t("settings.about")}</h3>
            <dl>
              <dt>{t("settings.desktop")}</dt><dd>{props.probe.reachable ? desktop() : t("settings.serviceOff")}</dd>
              <dt>{t("settings.capture")}</dt><dd>{props.probe.reachable ? methods() : t("settings.serviceOff")}</dd>
              <dt>{t("settings.appVersion")}</dt><dd>{props.panelVersion || t("settings.unknown")}</dd>
              <dt>{t("settings.serviceVersion")}</dt><dd>{props.serviceVersion || t("settings.unknown")}</dd>
            </dl>
          </section>
        </div>
        <div class="dialog-actions">
          <button class="btn" onClick={close} disabled={props.setup.installing()}>{t("settings.close")}</button>
        </div>
      </div>
    </AccessibleDialog>
  );
}
