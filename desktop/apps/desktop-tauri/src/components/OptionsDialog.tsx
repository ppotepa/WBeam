import { For, Show, createMemo, createSignal } from "solid-js";
import type { CaptureBackend, ConnectEncoderMode, DeviceBasic, HostProbeBrief, QualityMode } from "../types";
import encoderOptions from "../config/connect-encoder-options.json";
import { resolveExtendBackend, type SupportedCaptureBackend } from "../managers/backendPolicy";
import { isWirelessSerial } from "../managers/deviceView";
import {
  DEFAULT_SESSION_OPTIONS, SIZE_PRESETS, resolveUseBackend, sizeForPreset, touchProblem, type SessionOptions,
} from "../managers/sessionOptions";
import { captureLabel } from "../managers/uiText";
import { AccessibleDialog } from "./AccessibleDialog";

const QUALITY: readonly { id: QualityMode; label: string; hint: string }[] = [
  { id: "adaptive", label: "Automatic", hint: "Adjusts to the connection and the device." },
  { id: "manual", label: "Fixed", hint: "Always uses the values you set." },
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
  const usable = (id: SupportedCaptureBackend) => resolveExtendBackend(id, props.probe) !== null;
  const touchHint = () => {
    const problem = touchProblem(props.device, props.probe);
    if (problem) return problem;
    if (isWirelessSerial(props.device.serial)) {
      return "Over Wi-Fi use it only in a network you trust: another device there could pose as this one. A cable is safe anywhere.";
    }
    if (backend() !== "evdi") return "Works when you mirror a screen. To extend the desktop with touch, use the display driver (EVDI).";
    return "Tap to click, slide to scroll, tap with two fingers for the right button. To select or move something, tap, then press again and drag. Whoever holds the device can use this computer.";
  };
  const mainScreenHint = () => {
    if (props.probe.touch === "unsupported") return "Works only on the GNOME desktop for now.";
    if (backend() !== "evdi") return "Works only when the display driver (EVDI) extends the desktop.";
    return "Moves the top bar and the app menu to the device while it is connected. Without them you only see the windows that you drag there.";
  };
  const sizeLabel = (id: string, label: string) => {
    const size = sizeForPreset(props.device, id)?.replace("x", " × ");
    if (id === "device_max") return size ? `Match the device (${size})` : "Match the device";
    if (id === "device_current") return size ? `Current device setting (${size})` : "Current device setting";
    return size ?? label;
  };

  return (
    <AccessibleDialog label={`Options for ${props.device.model}`} onClose={props.onClose}>
      <form class="dialog" onSubmit={(event) => { event.preventDefault(); props.onSave(options()); }}>
        <h2>Options for {props.device.model}</h2>
        <div class="dialog-body">
          <Show when={props.inUse}><p class="notice" role="status">Changes apply the next time you start.</p></Show>

          <fieldset>
            <legend>Picture quality</legend>
            <For each={QUALITY}>
              {(item) => (
                <label class="choice">
                  <input
                    type="radio" name="quality" value={item.id} checked={options().quality === item.id}
                    onChange={() => patch({ quality: item.id })}
                  />
                  <span><strong>{item.label}</strong><small>{item.hint}</small></span>
                </label>
              )}
            </For>
            <Show when={options().quality === "manual"}>
              <div class="fields two">
                <label>
                  <span>Frame rate: {options().fps} fps</span>
                  <input id="fps" type="range" min="24" max="120" value={options().fps}
                    onInput={(e) => patch({ fps: Number(e.currentTarget.value) })} />
                </label>
                <label>
                  <span>Data rate limit: {options().mbps} Mbps</span>
                  <input id="mbps" type="range" min="1" max="200" value={options().mbps}
                    onInput={(e) => patch({ mbps: Number(e.currentTarget.value) })} />
                </label>
              </div>
            </Show>
          </fieldset>

          <div class="fields">
            <label>
              <span>Picture size</span>
              <select id="size" value={options().sizeId} onChange={(e) => patch({ sizeId: e.currentTarget.value })}>
                <For each={SIZE_PRESETS}>{(item) => <option value={item.id}>{sizeLabel(item.id, item.label)}</option>}</For>
              </select>
              <small>A smaller picture needs less data but is less sharp. How large text looks is set in your desktop's display settings.</small>
            </label>
            <label>
              <span>Video format</span>
              <select id="codec" value={options().codec} onChange={(e) => patch({ codec: e.currentTarget.value as ConnectEncoderMode })}>
                <For each={encoderOptions.options}>{(item) => <option value={item.id}>{item.label}</option>}</For>
              </select>
              <small>H.264 works on every device. H.265 needs less data but not every device can play it.</small>
            </label>
            <label>
              <span>Extend desktop using</span>
              <select id="backend" value={options().backend} onChange={(e) => patch({ backend: e.currentTarget.value as CaptureBackend })}>
                <option value="auto">Automatic</option>
                <option value="evdi" disabled={!usable("evdi")}>{captureLabel("evdi")}</option>
                <option value="wayland_portal" disabled={!usable("wayland_portal")}>{captureLabel("wayland_portal")}</option>
              </select>
              <small>
                {backend()
                  ? `${options().backend === "auto" ? `Now: ${captureLabel(backend() ?? "")}. ` : ""}${backend() === "evdi" ? "Starts without asking." : "Your desktop asks for permission."}`
                  : "This can't add a display on this computer."}
              </small>
            </label>
          </div>

          <fieldset>
            <legend>Extended display</legend>
            <label class="choice">
              <input type="checkbox" checked={options().mainScreen} onChange={(e) => patch({ mainScreen: e.currentTarget.checked })} />
              <span>
                <strong>Make it the main screen</strong>
                <small>{mainScreenHint()}</small>
              </span>
            </label>
          </fieldset>

          <fieldset>
            <legend>Touch</legend>
            <label class="choice">
              <input type="checkbox" checked={options().touch} onChange={(e) => patch({ touch: e.currentTarget.checked })} />
              <span>
                <strong>Touch controls this computer</strong>
                <small>{touchHint()}</small>
              </span>
            </label>
          </fieldset>
        </div>
        <div class="dialog-actions">
          <button class="btn quiet" type="button" onClick={() => setOptions({ ...DEFAULT_SESSION_OPTIONS })}>Reset</button>
          <span class="spacer" />
          <button class="btn" type="button" onClick={() => props.onClose()}>Cancel</button>
          <button class="btn primary" type="submit">Save</button>
        </div>
      </form>
    </AccessibleDialog>
  );
}
