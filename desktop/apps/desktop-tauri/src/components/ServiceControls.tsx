import { Show, createSignal } from "solid-js";
import type { ServiceStatus } from "../types";
import { t } from "../i18n";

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
  // Asking and taking back swap the buttons, so the focus goes along.
  let keep!: HTMLButtonElement;
  let remove!: HTMLButtonElement;
  const confirm = (on: boolean) => {
    setConfirmRemove(on);
    (on ? keep : remove)?.focus();
  };
  const state = () => {
    if (!props.service.available) return t("service.unavailable");
    if (props.service.portTaken) return t("service.portTaken", { port: props.service.portTaken });
    if (!props.service.installed) return t("service.missing");
    return t(props.service.active ? "service.on" : "service.off");
  };
  return (
    <section class="setting">
      <h3>{t("service.title")}</h3>
      <p>{state()}</p>
      <Show when={props.service.available}>
        <div class="row">
          <Show when={!props.service.installed}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onInstall()}>{t("service.install")}</button>
          </Show>
          <Show when={props.upgradeAvailable}>
            <button class="btn primary" disabled={props.busy} onClick={() => void props.onUpgrade()}>{t("service.update")}</button>
          </Show>
          <Show when={props.service.installed && !props.service.active}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onStart()}>{t("service.start")}</button>
          </Show>
          <Show when={props.service.active}>
            <button class="btn" disabled={props.busy} onClick={() => void props.onStop()}>{t("service.stop")}</button>
          </Show>
          <Show when={props.service.installed && !confirmRemove()}>
            <button ref={remove} class="btn quiet" disabled={props.busy} onClick={() => confirm(true)}>{t("service.remove")}</button>
          </Show>
        </div>
        <Show when={confirmRemove() && props.service.installed}>
          <div class="notice warn" role="alert">
            <p>{t("service.removeAsk")}</p>
            <div class="row">
              <button
                class="btn danger" disabled={props.busy}
                onClick={() => { setConfirmRemove(false); void props.onUninstall(); }}
              >
                {t("service.remove")}
              </button>
              <button ref={keep} class="btn" onClick={() => confirm(false)}>{t("service.keep")}</button>
            </div>
          </div>
        </Show>
      </Show>
    </section>
  );
}
