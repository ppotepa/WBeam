import { Match, Show, Switch, createUniqueId } from "solid-js";
import AlertTriangle from "lucide-solid/icons/alert-triangle";
import Check from "lucide-solid/icons/check";
import Loader2 from "lucide-solid/icons/loader-2";
import Paperclip from "lucide-solid/icons/paperclip";
import SlidersHorizontal from "lucide-solid/icons/sliders-horizontal";
import Square from "lucide-solid/icons/square";
import type { DeviceBasic, SessionUse, Transfer } from "../types";
import { isWirelessSerial, type DeviceView } from "../managers/deviceView";
import { landscapeSize } from "../managers/sessionOptions";
import { t } from "../i18n";
import { BatteryIcon, DeviceTypeIcon } from "./DeviceIndicators";
import { DisplayPictogram } from "./DisplayPictogram";

function StateIcon(props: { readonly tone: DeviceView["tone"] }) {
  return (
    <Switch fallback={<span class="dot" />}>
      <Match when={props.tone === "busy"}><Loader2 size={18} class="spinning" /></Match>
      <Match when={props.tone === "ok"}><Check size={18} /></Match>
      <Match when={props.tone === "warn" || props.tone === "bad"}><AlertTriangle size={18} /></Match>
    </Switch>
  );
}

export function DeviceCard(props: {
  readonly device: DeviceBasic;
  readonly view: DeviceView;
  readonly error: string;
  readonly canExtend: boolean;
  readonly canMirror: boolean;
  // Extending waits for a new login, not for the driver.
  readonly needsLogin: boolean;
  // Whether the desktop asks which screen to mirror.
  readonly mirrorAsks: boolean;
  readonly startHint: string;
  // The same device has a second card: the way of that one.
  readonly alsoBy?: "cable" | "wifi";
  readonly customOptions: boolean;
  // Set when the app on the device is somebody else's: one click replaces it.
  readonly onReplace?: () => void;
  readonly onStart: (use: SessionUse) => void;
  readonly onStop: () => void;
  // For a cable without USB debugging: switch it over, and get the app.
  readonly onConnect: () => void;
  readonly onReleases: () => void;
  readonly onOptions: () => void;
  readonly transfer?: Transfer;
  // Files are dragged over this card.
  readonly dropping: boolean;
  readonly onSendFile: () => void;
  readonly onCancelSend: () => void;
  readonly onDismissSend: () => void;
}) {
  const titleId = createUniqueId();
  let card!: HTMLLIElement;
  // The pressed button goes away with the state. The card keeps the keyboard's place.
  const keepPlace = (act: () => void) => () => {
    card.focus();
    act();
  };
  const stage = () => props.view.stage;
  const cable = () => Boolean(props.device.usbState);
  const link = () => {
    if (cable()) return t("card.cableFact");
    return isWirelessSerial(props.device.serial) ? "Wi-Fi" : "USB";
  };
  const facts = () => [
    link(),
    `${props.device.platform} ${props.device.osVersion}`.trim(),
    // Without USB debugging the size is only known once the app answers.
    props.device.maxResolution === "unknown" ? ""
      : (landscapeSize(props.device.maxResolution) ?? props.device.maxResolution).replace("x", "\u00a0×\u00a0"),
  ].filter(Boolean).join(", ");
  // A start installs or updates the app first.
  const canStart = () => ["ready", "failed", "needs-app", "needs-update"].includes(stage());
  // Then replacing is the only thing that gets further.
  const replaces = () => props.onReplace !== undefined && canStart();
  const canStop = () => stage() === "live" || stage() === "no-picture" || stage() === "starting";

  return (
    <li
      ref={card} tabindex="-1" class="device" classList={{ dropping: props.dropping }}
      data-serial={props.device.serial} aria-labelledby={titleId}
    >
      <Show when={props.dropping}>
        <p class="drop-here">{t("files.drop", { name: props.device.model })}</p>
      </Show>
      <div class="device-head">
        <span class="device-icon"><DeviceTypeIcon type={props.device.deviceClass} /></span>
        <div class="device-name">
          <h2 id={titleId} title={props.device.serial}>{props.device.model}</h2>
          <p>
            {facts()}
            <Show when={!cable()}>
              <span class="battery" title={t(props.device.batteryCharging ? "card.charging" : "card.battery")}>
                <BatteryIcon level={props.device.batteryLevel} charging={props.device.batteryCharging} />
                {props.device.batteryPercent}
              </span>
            </Show>
          </p>
        </div>
        <button
          class="btn quiet" onClick={() => props.onOptions()}
          aria-label={t(props.customOptions ? "card.optionsChangedFor" : "card.optionsFor", { name: props.device.model })}
        >
          <SlidersHorizontal size={16} />
          {t("card.options")}
          <Show when={props.customOptions}><span class="changed-mark" title={t("card.changed")} /></Show>
        </button>
      </div>

      <Show when={props.alsoBy}>
        <p class="hint">{t(props.alsoBy === "cable" ? "card.alsoCable" : "card.alsoWifi")}</p>
      </Show>

      <div class={`device-state tone-${props.view.tone}`}>
        <StateIcon tone={props.view.tone} />
        <div>
          <strong role="status">{props.view.title}</strong>
          <Show when={!replaces() && props.view.detail}><p>{props.view.detail}</p></Show>
        </div>
      </div>

      <Show when={props.error && stage() !== "working"}>
        <p class="notice bad" role="alert">{props.error}</p>
      </Show>

      <Show when={replaces()}>
        <button class="btn primary wide" onClick={keepPlace(() => props.onReplace?.())}>{t("card.replaceApp")}</button>
        <p class="hint">{t("card.replaceHint")}</p>
      </Show>

      <Show when={stage() === "cable-connect"}>
        <button class="btn primary wide" onClick={keepPlace(() => props.onConnect())} aria-label={t("card.connectNamed", { name: props.device.model })}>
          {t("card.connect")}
        </button>
      </Show>
      <Show when={stage() === "cable-connect" || props.device.usbState === "no-app"}>
        <button class="btn quiet" type="button" onClick={() => props.onReleases()}>{t("guide.releases")}</button>
      </Show>

      <Show when={canStart() && !replaces()}>
        <div class="uses">
          <button
            class="use primary" disabled={!props.canExtend} onClick={keepPlace(() => props.onStart("extend"))}
            aria-label={t("card.extendTo", { name: props.device.model })}
          >
            <DisplayPictogram use="extend" />
            <strong>{t("card.extend")}</strong>
            <span>{t(props.canExtend ? "card.extendAdds" : props.needsLogin ? "card.extendNeedsLogin" : "card.extendNeedsDriver")}</span>
          </button>
          <button
            class="use" disabled={!props.canMirror} onClick={keepPlace(() => props.onStart("mirror"))}
            aria-label={t("card.mirrorOn", { name: props.device.model })}
          >
            <DisplayPictogram use="mirror" />
            <strong>{t("card.mirror")}</strong>
            <span>{t(!props.canMirror ? "card.mirrorNeeds" : props.mirrorAsks ? "card.mirrorPick" : "card.mirrorSame")}</span>
          </button>
        </div>
        <Show when={props.startHint}><p class="hint">{props.startHint}</p></Show>
      </Show>

      <Show when={canStop()}>
        <button class="btn wide" onClick={keepPlace(() => props.onStop())} aria-label={t("card.stopNamed", { name: props.device.model })}>
          <Square size={15} />
          {t(stage() === "starting" ? "card.cancel" : "card.stop")}
        </button>
      </Show>

      <Show when={props.transfer?.running ? props.transfer : undefined}>
        {(transfer) => (
          <div class="transfer">
            <p>
              {t("files.sending", { name: transfer().name })}
              <Show when={transfer().total > 1}>{` (${transfer().done + 1}/${transfer().total})`}</Show>
            </p>
            {/* Without a value the bar only shows that something moves. */}
            <Show
              when={transfer().percent !== null}
              fallback={<progress aria-label={t("files.sending", { name: transfer().name })} />}
            >
              <progress max="100" value={transfer().percent ?? 0} aria-label={t("files.sending", { name: transfer().name })} />
            </Show>
            <button class="btn" type="button" onClick={() => props.onCancelSend()}>{t("card.cancel")}</button>
          </div>
        )}
      </Show>
      <Show when={!props.transfer?.running && props.transfer}>
        {(transfer) => (
          <>
            <Show when={transfer().arrived.length > 0}>
              <p class="notice ok" role="status">{t("files.arrived", { names: transfer().arrived.join(", ") })}</p>
            </Show>
            <Show when={transfer().error}><p class="notice bad" role="alert">{transfer().error}</p></Show>
          </>
        )}
      </Show>
      <Show when={!props.transfer?.running && !cable()}>
        <div class="row">
          <button class="btn quiet" type="button" onClick={() => props.onSendFile()} title={t("files.orDrop")}>
            <Paperclip size={16} />
            {t("files.send")}
          </button>
          <Show when={props.transfer}>
            <button class="btn quiet" type="button" onClick={() => props.onDismissSend()}>{t("files.dismiss")}</button>
          </Show>
        </div>
      </Show>
    </li>
  );
}
