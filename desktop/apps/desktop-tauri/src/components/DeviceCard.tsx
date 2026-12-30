import { Match, Show, Switch, createUniqueId } from "solid-js";
import AlertTriangle from "lucide-solid/icons/alert-triangle";
import Check from "lucide-solid/icons/check";
import Download from "lucide-solid/icons/download";
import Loader2 from "lucide-solid/icons/loader-2";
import SlidersHorizontal from "lucide-solid/icons/sliders-horizontal";
import Square from "lucide-solid/icons/square";
import type { DeviceBasic, SessionUse } from "../types";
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
  // Whether the desktop asks which screen to mirror.
  readonly mirrorAsks: boolean;
  readonly startHint: string;
  readonly customOptions: boolean;
  readonly onInstall: () => void;
  readonly onStart: (use: SessionUse) => void;
  readonly onStop: () => void;
  readonly onOptions: () => void;
}) {
  const titleId = createUniqueId();
  const stage = () => props.view.stage;
  const facts = () => [
    isWirelessSerial(props.device.serial) ? "Wi-Fi" : "USB",
    `${props.device.platform} ${props.device.osVersion}`.trim(),
    (landscapeSize(props.device.maxResolution) ?? props.device.maxResolution).replace("x", " × "),
  ].filter(Boolean).join(", ");
  const canStart = () => stage() === "ready" || stage() === "failed";
  const canStop = () => stage() === "live" || stage() === "no-picture" || stage() === "starting";

  return (
    <li class="device" aria-labelledby={titleId}>
      <div class="device-head">
        <span class="device-icon"><DeviceTypeIcon type={props.device.deviceClass} /></span>
        <div class="device-name">
          <h2 id={titleId} title={props.device.serial}>{props.device.model}</h2>
          <p>
            {facts()}
            <span class="battery" title={t(props.device.batteryCharging ? "card.charging" : "card.battery")}>
              <BatteryIcon level={props.device.batteryLevel} charging={props.device.batteryCharging} />
              {props.device.batteryPercent}
            </span>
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

      <div class={`device-state tone-${props.view.tone}`}>
        <StateIcon tone={props.view.tone} />
        <div>
          <strong role="status">{props.view.title}</strong>
          <Show when={props.view.detail}><p>{props.view.detail}</p></Show>
        </div>
      </div>

      <Show when={props.error && stage() !== "working"}>
        <p class="notice bad" role="alert">{props.error}</p>
      </Show>

      <Show when={stage() === "needs-app" || stage() === "needs-update"}>
        <button class="btn primary wide" onClick={() => props.onInstall()}>
          <Download size={17} />
          {t(stage() === "needs-app" ? "card.installApp" : "card.updateApp")}
        </button>
      </Show>

      <Show when={canStart()}>
        <div class="uses">
          <button
            class="use primary" disabled={!props.canExtend} onClick={() => props.onStart("extend")}
            aria-label={t("card.extendTo", { name: props.device.model })}
          >
            <DisplayPictogram use="extend" />
            <strong>{t("card.extend")}</strong>
            <span>{t(props.canExtend ? "card.extendAdds" : "card.extendNeedsDriver")}</span>
          </button>
          <button
            class="use" disabled={!props.canMirror} onClick={() => props.onStart("mirror")}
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
        <button class="btn wide" onClick={() => props.onStop()} aria-label={t("card.stopNamed", { name: props.device.model })}>
          <Square size={15} />
          {t(stage() === "starting" ? "card.cancel" : "card.stop")}
        </button>
      </Show>
    </li>
  );
}
