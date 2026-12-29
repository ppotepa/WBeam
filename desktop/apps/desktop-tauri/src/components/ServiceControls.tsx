import { Show, createSignal } from "solid-js";
import type { ServiceStatus } from "../types";

// Only the actions that make sense in the current state are shown.
export function ServiceControls(props: {
  readonly service: ServiceStatus;
  readonly busy: boolean;
  readonly upgradeAvailable: boolean;
  readonly onInstall: () => Promise<unknown> | void;
  readonly onUpgrade: () => Promise<unknown> | void;
  readonly onUninstall: () => Promise<unknown> | void;
  readonly onStart: () => Promise<unknown> | void;
  readonly onStop: () => Promise<unknown> | void;
}) {
  const [confirmRemove, setConfirmRemove] = createSignal(false);
  const state = () => {
    if (!props.service.available) return "Can't be managed here: systemd user services are not available.";
    if (!props.service.installed) return "Not installed.";
    return props.service.active ? "On. It starts with your session." : "Installed, but switched off.";
  };
  return (
    <section class="setting">
      <h3>Background service</h3>
      <p>{state()}</p>
      <Show when={props.service.available}>
        <div class="row">
          <Show when={!props.service.installed}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onInstall()}>Install and start</button>
          </Show>
          <Show when={props.upgradeAvailable}>
            <button class="btn primary" disabled={props.busy} onClick={() => void props.onUpgrade()}>Update</button>
          </Show>
          <Show when={props.service.installed && !props.service.active}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onStart()}>Start</button>
          </Show>
          <Show when={props.service.active}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onStop()}>Stop</button>
          </Show>
          <Show when={props.service.installed && !confirmRemove()}>
            <button class="btn quiet" disabled={props.busy} onClick={() => setConfirmRemove(true)}>Remove</button>
          </Show>
        </div>
        <Show when={confirmRemove() && props.service.installed}>
          <div class="notice warn" role="alert">
            <p>Remove the service? All pictures stop, and devices can't connect until you install it again.</p>
            <div class="row">
              <button
                class="btn danger" disabled={props.busy}
                onClick={() => { setConfirmRemove(false); void props.onUninstall(); }}
              >
                Remove
              </button>
              <button class="btn" onClick={() => setConfirmRemove(false)}>Keep</button>
            </div>
          </div>
        </Show>
      </Show>
    </section>
  );
}
