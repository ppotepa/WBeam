import { For, Show } from "solid-js";
import Cable from "lucide-solid/icons/cable";
import Wifi from "lucide-solid/icons/wifi";
import type { UnreadyDevice } from "../types";
import { unreadyDeviceHint } from "../managers/deviceView";
import { t } from "../i18n";

export function UnreadyDevices(props: { readonly devices: readonly UnreadyDevice[] }) {
  return (
    <For each={props.devices}>
      {(device) => (
        <div class="notice warn" role="status">
          <strong>{t("guide.unready")}</strong>
          <p>{unreadyDeviceHint(device.state)}</p>
          <p class="serial">{device.serial}</p>
        </div>
      )}
    </For>
  );
}

// The screen a new user sees first: what to do on the device, step by step.
export function ConnectGuide(props: {
  readonly onWireless: () => void;
  readonly onReleases: () => void;
  readonly waiting: boolean;
}) {
  return (
    <section class="guide" aria-labelledby="guide-title">
      <h2 id="guide-title">{t("guide.title")}</h2>
      <Show when={props.waiting}>
        <p class="hint">{t("guide.appears")}</p>
      </Show>
      <details class="guide-method" open name="connect-method">
        <summary data-show={t("guide.show")} data-hide={t("guide.hide")}><Cable size={18} /> {t("guide.usb")}</summary>
        <ol>
          <li>{t("guide.usb1")}</li>
          <li>{t("guide.usb2")}</li>
          <li>{t("guide.usb3")}</li>
        </ol>
      </details>
      <details class="guide-method" name="connect-method">
        <summary data-show={t("guide.show")} data-hide={t("guide.hide")}><Cable size={18} /> {t("guide.cable")}</summary>
        <ol>
          <li>{t("guide.cable1")}</li>
          <li>{t("guide.cable2")}</li>
          <li>{t("guide.cable3")}</li>
        </ol>
        <button class="btn" onClick={() => props.onReleases()}>{t("guide.releases")}</button>
      </details>
      <details class="guide-method" name="connect-method">
        <summary data-show={t("guide.show")} data-hide={t("guide.hide")}><Wifi size={18} /> {t("guide.wifi")}</summary>
        <ol>
          <li>{t("guide.wifi1")}</li>
          <li>{t("guide.wifi2")}</li>
          <li>{t("guide.wifi3")}</li>
        </ol>
        <button class="btn" onClick={() => props.onWireless()}>{t("guide.wifiButton")}</button>
      </details>
    </section>
  );
}
