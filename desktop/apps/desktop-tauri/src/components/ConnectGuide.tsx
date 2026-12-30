import { For, Show, createSignal } from "solid-js";
import Cable from "lucide-solid/icons/cable";
import Wifi from "lucide-solid/icons/wifi";
import type { UnreadyDevice } from "../types";
import { unreadyDeviceHint } from "../managers/deviceView";
import { t } from "../i18n";
import { Disclosure } from "./Disclosure";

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
  // One way of connecting is open at a time.
  const [open, setOpen] = createSignal("usb");
  const method = (id: string) => ({
    class: "guide-method",
    words: [t("guide.show"), t("guide.hide")] as const,
    get open() { return open() === id; },
    onToggle: (next: boolean) => setOpen(next ? id : ""),
  });
  return (
    <section class="guide" aria-labelledby="guide-title">
      <h2 id="guide-title">{t("guide.title")}</h2>
      <Show when={props.waiting}>
        <p class="hint">{t("guide.appears")}</p>
      </Show>
      <Disclosure {...method("usb")} label={<><Cable size={18} /> {t("guide.usb")}</>}>
        <ol>
          <li>{t("guide.usb1")}</li>
          <li>{t("guide.usb2")}</li>
          <li>{t("guide.usb3")}</li>
        </ol>
      </Disclosure>
      <Disclosure {...method("cable")} label={<><Cable size={18} /> {t("guide.cable")}</>}>
        <ol>
          <li>{t("guide.cable1")}</li>
          <li>{t("guide.cable2")}</li>
          <li>{t("guide.cable3")}</li>
        </ol>
        <button class="btn" onClick={() => props.onReleases()}>{t("guide.releases")}</button>
      </Disclosure>
      <Disclosure {...method("wifi")} label={<><Wifi size={18} /> {t("guide.wifi")}</>}>
        <ol>
          <li>{t("guide.wifi1")}</li>
          <li>{t("guide.wifi2")}</li>
          <li>{t("guide.wifi3")}</li>
        </ol>
        <button class="btn" onClick={() => props.onWireless()}>{t("guide.wifiButton")}</button>
      </Disclosure>
    </section>
  );
}
