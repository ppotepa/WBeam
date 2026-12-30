import { Show, createSignal } from "solid-js";
import Loader2 from "lucide-solid/icons/loader-2";
import { AccessibleDialog } from "./AccessibleDialog";
import { isPairingCode, isWirelessAddress } from "../managers/wirelessForm";
import { t } from "../i18n";

export function WirelessDialog(props: {
  readonly onPair: (address: string, code: string) => Promise<string>;
  readonly onConnect: (address: string) => Promise<string>;
  readonly onClose: () => void;
}) {
  const [pairAddress, setPairAddress] = createSignal("");
  const [code, setCode] = createSignal("");
  const [address, setAddress] = createSignal("");
  const [busy, setBusy] = createSignal<"pair" | "connect" | "">("");
  const [paired, setPaired] = createSignal(false);
  let connectInput!: HTMLInputElement;
  const [error, setError] = createSignal<{ step: "pair" | "connect"; text: string } | null>(null);

  async function run(step: "pair" | "connect", work: () => Promise<string>, done: () => void): Promise<void> {
    if (busy()) return;
    setBusy(step);
    setError(null);
    try {
      await work();
      done();
    } catch (err) {
      setError({ step, text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy("");
    }
  }

  function pair(event: Event): void {
    event.preventDefault();
    if (!busy()) setPaired(false);
    void run("pair", () => props.onPair(pairAddress().trim(), code().trim()), () => {
      setPaired(true);
      // Same device, different port: only the port is left to type.
      if (!address()) setAddress(pairAddress().trim().replace(/:\d+$/, ":"));
      connectInput.focus();
    });
  }

  function connect(event: Event): void {
    event.preventDefault();
    void run("connect", () => props.onConnect(address().trim()), () => props.onClose());
  }

  return (
    <AccessibleDialog label={t("wifi.title")} onClose={() => { if (!busy()) props.onClose(); }}>
      <section class="dialog">
        <h2>{t("wifi.title")}</h2>
        <div class="dialog-body">
          <form onSubmit={pair}>
            <h3>{t("wifi.pairTitle")}</h3>
            <p class="hint">{t("wifi.pairHint")}</p>
            <div class="fields two">
              <label>
                <span>{t("wifi.address")}</span>
                <input
                  id="pair-address" inputmode="url" autocomplete="off" spellcheck={false} placeholder="192.168.1.20:37123"
                  value={pairAddress()} onInput={(e) => setPairAddress(e.currentTarget.value)}
                />
              </label>
              <label>
                <span>{t("wifi.code")}</span>
                <input
                  id="pair-code" inputmode="numeric" autocomplete="off" maxlength={6} placeholder="123456"
                  value={code()} onInput={(e) => setCode(e.currentTarget.value)}
                />
              </label>
            </div>
            <Show when={error()?.step === "pair"}><p class="notice bad" role="alert">{error()?.text}</p></Show>
            <Show when={paired()}><p class="notice ok" role="status">{t("wifi.paired")}</p></Show>
            <button class="btn" type="submit" disabled={!!busy() || !isWirelessAddress(pairAddress()) || !isPairingCode(code())}>
              <Show when={busy() === "pair"}><Loader2 size={16} class="spinning" /></Show>
              {t("wifi.pair")}
            </button>
          </form>

          <form id="wireless-connect" onSubmit={connect}>
            <h3>{t("wifi.connectTitle")}</h3>
            <p class="hint">{t("wifi.connectHint")}</p>
            <div class="fields">
              <label>
                <span>{t("wifi.address")}</span>
                <input
                  ref={connectInput} id="connect-address" inputmode="url" autocomplete="off" spellcheck={false} placeholder="192.168.1.20:41234"
                  value={address()} onInput={(e) => setAddress(e.currentTarget.value)}
                />
              </label>
            </div>
            <Show when={error()?.step === "connect"}><p class="notice bad" role="alert">{error()?.text}</p></Show>
          </form>
        </div>
        <div class="dialog-actions">
          <button class="btn" type="button" onClick={() => props.onClose()} disabled={!!busy()}>{t("wifi.close")}</button>
          <button class="btn primary" type="submit" form="wireless-connect" disabled={!!busy() || !isWirelessAddress(address())}>
            <Show when={busy() === "connect"}><Loader2 size={16} class="spinning" /></Show>
            {t("wifi.connect")}
          </button>
        </div>
      </section>
    </AccessibleDialog>
  );
}
