import { For, Show } from "solid-js";
import Cable from "lucide-solid/icons/cable";
import Wifi from "lucide-solid/icons/wifi";
import type { UnreadyDevice } from "../types";
import { unreadyDeviceHint } from "../managers/deviceView";

export function UnreadyDevices(props: { readonly devices: readonly UnreadyDevice[] }) {
  return (
    <For each={props.devices}>
      {(device) => (
        <div class="notice warn" role="status">
          <strong>A device is connected but not ready</strong>
          <p>{unreadyDeviceHint(device.state)}</p>
          <p class="serial">{device.serial}</p>
        </div>
      )}
    </For>
  );
}

// The screen a new user sees first: what to do on the device, step by step.
export function ConnectGuide(props: { readonly onWireless: () => void; readonly waiting: boolean }) {
  return (
    <section class="guide" aria-labelledby="guide-title">
      <h2 id="guide-title">Connect an Android device</h2>
      <Show when={props.waiting}>
        <p class="hint">It appears here by itself, usually within a few seconds.</p>
      </Show>
      <details class="guide-method" open name="connect-method">
        <summary><Cable size={18} /> With a USB cable</summary>
        <ol>
          <li>On the device, open Settings, then About. Tap Build number seven times to unlock Developer options.</li>
          <li>In Developer options, turn on USB debugging.</li>
          <li>Plug the device into this computer and tap Allow on its screen.</li>
        </ol>
      </details>
      <details class="guide-method" name="connect-method">
        <summary><Wifi size={18} /> Over Wi-Fi</summary>
        <ol>
          <li>Connect the device and this computer to the same network. The device needs Android 11 or newer.</li>
          <li>Unlock Developer options: Settings, About, tap Build number seven times.</li>
          <li>In Developer options, open Wireless debugging and turn it on.</li>
        </ol>
        <button class="btn" onClick={() => props.onWireless()}>Enter the Wi-Fi address</button>
      </details>
    </section>
  );
}
