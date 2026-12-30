import { For, Show, createMemo, createSignal } from "solid-js";
import type { CaptureBackend, ConnectEncoderMode, DeviceBasic, HostProbeBrief, QualityMode } from "../types";
import encoderOptions from "../config/connect-encoder-options.json";
import { mirrorsSilently, ownBackend, resolveExtendBackend } from "../managers/backendPolicy";
import { isWirelessSerial } from "../managers/deviceView";
import {
  DEFAULT_SESSION_OPTIONS, SIZE_PRESETS, fixedMbps, mostMbps, isOwnDisplay, resolveUseBackend, sizeForPreset, touchProblem, exposedKey,
  type SessionOptions,
} from "../managers/sessionOptions";
import { captureLabel } from "../managers/uiText";
import { AccessibleDialog } from "./AccessibleDialog";
import { t, type Key } from "../i18n";

const QUALITY: readonly { id: QualityMode; label: Key; hint: Key }[] = [
  { id: "adaptive", label: "options.auto", hint: "options.autoHint" },
  { id: "manual", label: "options.fixed", hint: "options.fixedHint" },
];

export function OptionsDialog(props: {
  readonly device: DeviceBasic;
  readonly initial: SessionOptions;
  readonly probe: HostProbeBrief;
  readonly inUse: boolean;
  readonly onSave: (options: SessionOptions) => void;
  readonly onClose: () => void;
}) {
  const [options, setOptions] = createSignal<SessionOptions>({ ...props.initial });
  const patch = (next: Partial<SessionOptions>) => setOptions((prev) => ({ ...prev, ...next }));
  const backend = createMemo(() => resolveUseBackend("extend", options(), props.probe));
  // Only the ways that exist here are offered.
  const ways = () => (["gnome", "kde", "wlroots", "evdi", "wayland_portal"] as const)
    .filter((id) => resolveExtendBackend(id, props.probe) !== null);
  const chosen = () => ways().find((id) => id === options().backend) ?? "auto";
  const touchHint = () => {
    const problem = touchProblem(props.device, props.probe, backend());
    // Another way of extending takes no touches, but this desktop's own does.
    if (problem && problem === t("touch.problemGnome") && ownBackend(props.probe)) return needsOwn();
    if (problem) return problem;
    if (isWirelessSerial(props.device.serial)) return t("options.touchWifi");
    if (!isOwnDisplay(backend())) return t("options.touchMirrorOnly");
    return t("options.touchHint");
  };
  const needsOwn = () => t("options.needsOwn", { label: captureLabel(ownBackend(props.probe) ?? "") });
  const mainScreenHint = () => {
    const chosen = backend();
    // The driver's display can become the main screen only on GNOME.
    if (chosen === "gnome" || chosen === "kde" || (chosen === "evdi" && props.probe.touch !== "unsupported")) {
      return t("options.mainHint");
    }
    if (mirrorsSilently(props.probe)) return needsOwn();
    return t(props.probe.touch === "unsupported" ? "options.mainGnomeOnly" : "options.mainNeedsDriver");
  };
  // The main one first; it is the one that is mirrored without a choice.
  const screens = () => mirrorsSilently(props.probe)
    ? [...(props.probe.monitors ?? [])].sort((a, b) => Number(b.primary) - Number(a.primary))
    : [];
  const screenChosen = () => screens().find((item) => !item.primary && item.connector === options().monitor)?.connector ?? "";
  const autoStartHint = () => {
    if (options().lastUse !== "mirror") return t("options.autoStartHint");
    return t(mirrorsSilently(props.probe) ? "options.autoStartSame" : "options.autoStartMirror");
  };
  const sizeLabel = (id: string, label: string) => {
    const size = sizeForPreset(props.device, id)?.replace("x", " × ");
    if (id === "device_max") return size ? t("options.sizeDeviceWith", { size }) : t("options.sizeDevice");
    if (id === "device_current") return size ? t("options.sizeCurrentWith", { size }) : t("options.sizeCurrent");
    return size ?? label;
  };

  return (
    <AccessibleDialog label={t("options.title", { name: props.device.model })} onClose={props.onClose}>
      <form class="dialog" onSubmit={(event) => { event.preventDefault(); props.onSave(options()); }}>
        <h2>{t("options.title", { name: props.device.model })}</h2>
        <div class="dialog-body">
          <Show when={props.inUse}><p class="notice" role="status">{t("options.nextStart")}</p></Show>

          <fieldset>
            <legend>{t("options.quality")}</legend>
            <For each={QUALITY}>
              {(item) => (
                <label class="choice">
                  <input
                    type="radio" name="quality" value={item.id} checked={options().quality === item.id}
                    onChange={() => patch({ quality: item.id })}
                  />
                  <span><strong>{t(item.label)}</strong><small>{t(item.hint)}</small></span>
                </label>
              )}
            </For>
            <Show when={options().quality === "manual"}>
              <div class="fields two">
                <label>
                  <span>{t("options.frameRate", { fps: options().fps })}</span>
                  <input id="fps" type="range" min="24" max="120" value={options().fps}
                    onInput={(e) => patch({ fps: Number(e.currentTarget.value) })} />
                </label>
                <label>
                  <span>{t("options.dataRate", { mbps: fixedMbps(options(), props.device) })}</span>
                  <input id="mbps" type="range" min="1" max={mostMbps(options().codec)}
                    value={fixedMbps(options(), props.device)}
                    onInput={(e) => patch({ mbps: Number(e.currentTarget.value) })} />
                </label>
              </div>
            </Show>
          </fieldset>

          <div class="fields">
            <label>
              <span>{t("options.size")}</span>
              <select id="size" value={options().sizeId} onChange={(e) => patch({ sizeId: e.currentTarget.value })}>
                <For each={SIZE_PRESETS}>{(item) => <option value={item.id}>{sizeLabel(item.id, item.label)}</option>}</For>
              </select>
              <small>{t("options.sizeHint")}</small>
            </label>
            <label>
              <span>{t("options.codec")}</span>
              <select id="codec" value={options().codec} onChange={(e) => patch({ codec: e.currentTarget.value as ConnectEncoderMode })}>
                <For each={encoderOptions.options}>{(item) => <option value={item.id}>{item.label}</option>}</For>
              </select>
              <small>{t("options.codecHint")}</small>
            </label>
            <Show when={screens().length > 1}>
              <label>
                <span>{t("options.monitor")}</span>
                <select id="monitor" onChange={(e) => patch({ monitor: e.currentTarget.value })}>
                  <For each={screens()}>
                    {(screen) => (
                      <option value={screen.primary ? "" : screen.connector} selected={screenChosen() === (screen.primary ? "" : screen.connector)}>
                        {t(screen.primary ? "options.monitorMain" : "options.monitorOther", {
                          name: screen.name || screen.connector, size: `${screen.width} × ${screen.height}`,
                        })}
                      </option>
                    )}
                  </For>
                </select>
              </label>
            </Show>
            <Show when={ways().length > 1}>
              <label>
                <span>{t("options.backend")}</span>
                <select id="backend" onChange={(e) => patch({ backend: e.currentTarget.value as CaptureBackend })}>
                  <option value="auto" selected={chosen() === "auto"}>{t("options.backendAuto")}</option>
                  <For each={ways()}>{(id) => <option value={id} selected={chosen() === id}>{captureLabel(id)}</option>}</For>
                </select>
                <small>
                  {backend()
                    ? `${chosen() === "auto" ? `${t("options.backendNow", { label: captureLabel(backend() ?? "") })} ` : ""}${t(isOwnDisplay(backend()) ? "options.backendSilent" : "options.backendAsks")}`
                    : t("options.backendNone")}
                </small>
              </label>
            </Show>
          </div>

          {/* Sway has no main screen. */}
          <Show when={props.probe.desktop !== "sway"}>
            <fieldset>
              <legend>{t("options.extended")}</legend>
              <label class="choice">
                <input type="checkbox" checked={options().mainScreen} onChange={(e) => patch({ mainScreen: e.currentTarget.checked })} />
                <span>
                  <strong>{t("options.main")}</strong>
                  <small>{mainScreenHint()}</small>
                </span>
              </label>
            </fieldset>
          </Show>

          <fieldset>
            <legend>{t("options.touch")}</legend>
            <label class="choice">
              <input type="checkbox" checked={options().touch} onChange={(e) => patch({ touch: e.currentTarget.checked })} />
              <span>
                <strong>{t("options.touchLabel")}</strong>
                <small>{touchHint()}</small>
              </span>
            </label>
          </fieldset>

          <fieldset>
            <legend>{t("options.share")}</legend>
            <label class="choice">
              <input type="checkbox" checked={options().audio} onChange={(e) => patch({ audio: e.currentTarget.checked })} />
              <span><strong>{t("options.audio")}</strong><small>{t("options.audioHint")}</small></span>
            </label>
            <label class="choice">
              <input type="checkbox" checked={options().clipboard} onChange={(e) => patch({ clipboard: e.currentTarget.checked })} />
              <span><strong>{t("options.clipboard")}</strong><small>{exposedKey(props.device) || t("options.clipboardHint")}</small></span>
            </label>
          </fieldset>

          <fieldset>
            <legend>{t("options.start")}</legend>
            <label class="choice">
              <input type="checkbox" checked={options().autoStart} onChange={(e) => patch({ autoStart: e.currentTarget.checked })} />
              <span>
                <strong>{t("options.autoStart")}</strong>
                <small>{autoStartHint()}</small>
              </span>
            </label>
          </fieldset>
        </div>
        <div class="dialog-actions">
          <button class="btn quiet" type="button" onClick={() => setOptions({ ...DEFAULT_SESSION_OPTIONS, lastUse: options().lastUse })}>{t("options.reset")}</button>
          <span class="spacer" />
          <button class="btn" type="button" onClick={() => props.onClose()}>{t("options.cancel")}</button>
          <button class="btn primary" type="submit">{t("options.save")}</button>
        </div>
      </form>
    </AccessibleDialog>
  );
}
