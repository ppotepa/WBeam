import { Show, createSignal, onMount, type JSX } from "solid-js";
import Loader2 from "lucide-solid/icons/loader-2";
import type { HostProbeBrief } from "../types";
import type { createEvdiSetup } from "../managers/evdiSetup";
import { captureLabel, isSupportedCaptureMode, safeUiText } from "../managers/uiText";
import { AccessibleDialog } from "./AccessibleDialog";

type EvdiSetup = ReturnType<typeof createEvdiSetup>;

function EvdiSection(props: { readonly setup: EvdiSetup; readonly streamsActive: boolean }) {
  const doctor = () => props.setup.doctor();
  const install = () => props.setup.install();
  return (
    <section class="setting">
      <h3>Virtual display driver (EVDI)</h3>
      <p class="hint">Adds displays without asking each time. You need it to use several devices at once.</p>
      <Show when={!props.setup.checking() || doctor()} fallback={<p role="status">Checking.</p>}>
        <p class={doctor()?.ok ? "notice ok" : "notice warn"} role="status">
          {safeUiText(doctor()?.ok ? "Ready to use." : doctor()?.message ?? "Not checked yet.")}
        </p>
      </Show>
      <Show when={doctor() && !doctor()?.ok}>
        <Show when={doctor()?.installHint}><p class="hint">{safeUiText(doctor()?.installHint ?? "")}</p></Show>
        <Show when={(doctor()?.missingDeps.length ?? 0) > 0}>
          <p class="hint">Missing: {safeUiText(doctor()?.missingDeps.join(", ") ?? "")}</p>
        </Show>
        <Show when={props.streamsActive}>
          <p class="notice warn">Stop all devices before you install the driver.</p>
        </Show>
      </Show>
      <Show when={install()}>
        {(status) => (
          <div role="status">
            <p class={`notice ${status().done ? (status().success ? "ok" : "bad") : ""}`}>
              <Show when={status().running}><Loader2 size={16} class="spinning" /> </Show>
              {status().done && status().success ? "Installed." : safeUiText(status().message)}
            </p>
            <Show when={status().running}><p class="hint">Your system may ask for an administrator password.</p></Show>
            <Show when={status().logs.length > 0}>
              <details open={status().done && !status().success}>
                <summary>Installer output</summary>
                <pre class="log">{status().logs.join("\n")}</pre>
              </details>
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
            Install driver
          </button>
        </Show>
        <button class="btn quiet" disabled={props.setup.checking() || props.setup.installing()} onClick={() => void props.setup.check()}>
          Check again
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
          <strong>Show the on-screen keyboard</strong>
          <small>GNOME opens it when you select a text field. This is GNOME's own setting, so it stays on without a device too.</small>
        </span>
      </label>
      <Show when={error()}><p class="notice bad" role="alert">{safeUiText(error())}</p></Show>
    </Show>
  );
}

function TouchSection(props: {
  readonly state: HostProbeBrief["touch"];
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
      <h3>Touch</h3>
      <p class="hint">Lets you use this computer from the device, when it extends the desktop or mirrors a screen. You can switch it off for each device in its Options.</p>
      <Show when={props.state === "ready"}>
        <p class="notice ok" role="status">Ready to use.</p>
        <KeyboardChoice keyboard={props.keyboard} />
      </Show>
      <Show when={props.state === "unsupported"}>
        <p class="notice" role="status">Touch works only on the GNOME desktop for now.</p>
      </Show>
      <Show when={props.state === "setup"}>
        <p class="notice warn">
          This needs a permission for your whole user account. Afterwards every program that you run can imitate
          a keyboard and a mouse, not only this one. Steam sets the same permission.
        </p>
        <Show when={error()}><p class="notice bad" role="alert">{safeUiText(error())}</p></Show>
        <Show when={busy()}><p class="hint" role="status">Your system asks for an administrator password.</p></Show>
        <div class="row">
          <button class="btn primary" disabled={busy()} onClick={() => void allow()}>
            <Show when={busy()}><Loader2 size={16} class="spinning" /></Show>
            Allow touch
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
  readonly probe: HostProbeBrief;
  readonly panelVersion: string;
  readonly serviceVersion: string;
  readonly updatedAt: string;
  readonly error: string;
  readonly keyboard: ScreenKeyboard;
  readonly onAllowTouch: () => Promise<void>;
  readonly onClose: () => void;
}) {
  onMount(() => { if (!props.setup.installing()) void props.setup.check(); });
  const methods = () => props.probe.availableBackends.filter(isSupportedCaptureMode).map(captureLabel).join(", ") || "none";
  const desktop = () => `${safeUiText(props.probe.desktop, "unsupported")}, ${safeUiText(props.probe.session, "legacy session")}`;
  // Closing while the installer runs would hide its result.
  const close = () => { if (!props.setup.installing()) props.onClose(); };
  return (
    <AccessibleDialog label="Settings" onClose={close}>
      <div class="dialog">
        <h2>Settings</h2>
        {/* The first button stops the service, so the body takes the focus instead. */}
        <div class="dialog-body" tabindex="-1" data-initial-focus>
          <Show when={props.error}><p class="notice bad" role="alert">{safeUiText(props.error)}</p></Show>
          {props.serviceControls}
          <EvdiSection setup={props.setup} streamsActive={props.streamsActive} />
          <Show when={props.probe.reachable}><TouchSection state={props.probe.touch} keyboard={props.keyboard} onAllow={props.onAllowTouch} /></Show>
          <section class="setting">
            <h3>About this computer</h3>
            <dl>
              <dt>Desktop</dt><dd>{props.probe.reachable ? desktop() : "unknown, the service is off"}</dd>
              <dt>Ways to capture</dt><dd>{props.probe.reachable ? methods() : "unknown, the service is off"}</dd>
              <dt>Expected app version</dt><dd>{props.panelVersion || "unknown"}</dd>
              <dt>Service version</dt><dd>{props.serviceVersion || "unknown"}</dd>
              <dt>Last change seen</dt><dd>{props.updatedAt}</dd>
            </dl>
          </section>
        </div>
        <div class="dialog-actions">
          <button class="btn" onClick={close} disabled={props.setup.installing()}>Close</button>
        </div>
      </div>
    </AccessibleDialog>
  );
}
