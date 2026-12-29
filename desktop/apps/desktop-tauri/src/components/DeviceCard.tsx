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
import { safeUiText } from "../managers/uiText";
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
            <span class="battery" title={props.device.batteryCharging ? "Charging" : "Battery"}>
              <BatteryIcon level={props.device.batteryLevel} charging={props.device.batteryCharging} />
              {props.device.batteryPercent}
            </span>
          </p>
        </div>
        <button
          class="btn quiet" onClick={() => props.onOptions()}
          aria-label={`Options for ${props.device.model}${props.customOptions ? " (changed)" : ""}`}
        >
          <SlidersHorizontal size={16} />
          Options
          <Show when={props.customOptions}><span class="changed-mark" title="Changed from the defaults" /></Show>
        </button>
      </div>

      <div class={`device-state tone-${props.view.tone}`} role="status">
        <StateIcon tone={props.view.tone} />
        <div>
          <strong>{props.view.title}</strong>
          <Show when={props.view.detail}><p>{safeUiText(props.view.detail)}</p></Show>
        </div>
      </div>

      <Show when={props.error && stage() !== "working"}>
        <p class="notice bad" role="alert">{safeUiText(props.error)}</p>
      </Show>

      <Show when={stage() === "needs-app" || stage() === "needs-update"}>
        <button class="btn primary wide" onClick={() => props.onInstall()}>
          <Download size={17} />
          {stage() === "needs-app" ? "Install app" : "Update app"}
        </button>
      </Show>

      <Show when={canStart()}>
        <div class="uses">
          <button
            class="use primary" disabled={!props.canExtend} onClick={() => props.onStart("extend")}
            aria-label={`Extend desktop to ${props.device.model}`}
          >
            <DisplayPictogram use="extend" />
            <strong>Extend desktop</strong>
            <span>{props.canExtend ? "Adds a new display" : "Needs the display driver"}</span>
          </button>
          <button
            class="use" disabled={!props.canMirror} onClick={() => props.onStart("mirror")}
            aria-label={`Mirror a screen on ${props.device.model}`}
          >
            <DisplayPictogram use="mirror" />
            <strong>Mirror a screen</strong>
            <span>{props.canMirror ? "You pick which one" : "Needs desktop screen sharing"}</span>
          </button>
        </div>
        <Show when={props.startHint}><p class="hint">{props.startHint}</p></Show>
      </Show>

      <Show when={canStop()}>
        <button class="btn wide" onClick={() => props.onStop()} aria-label={`Stop ${props.device.model}`}>
          <Square size={15} />
          {stage() === "starting" ? "Cancel" : "Stop"}
        </button>
      </Show>
    </li>
  );
}
