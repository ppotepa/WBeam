import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import Loader2 from "lucide-solid/icons/loader-2";
import type { DeviceBasic, PairingQr, WirelessService } from "../types";
import { AccessibleDialog } from "./AccessibleDialog";
import { addressFor, isConnected, isInUse, type KnownDevice } from "../managers/wifiMemory";
import { createEmptySearchWatch, isPairingCode, isWirelessAddress } from "../managers/wirelessForm";
import { t } from "../i18n";

// How often the network is asked again while the window is open.
const SEARCH_MS = 2000;
type Step = "pair" | "connect" | "found" | "qr";

export function WirelessDialog(props: {
  readonly devices: readonly DeviceBasic[];
  readonly known: readonly KnownDevice[];
  readonly onSearch: () => Promise<WirelessService[]>;
  readonly onPair: (address: string, code: string) => Promise<string>;
  readonly onConnect: (address: string) => Promise<string>;
  readonly onQr: () => Promise<PairingQr>;
  readonly onPairQr: (address: string, password: string) => Promise<void>;
  readonly onForget: (device: KnownDevice) => Promise<void>;
  readonly onClose: () => void;
}) {
  const [pairAddress, setPairAddress] = createSignal("");
  const [code, setCode] = createSignal("");
  const [address, setAddress] = createSignal("");
  const [busy, setBusy] = createSignal<Step | "">("");
  const [paired, setPaired] = createSignal<"pair" | "qr" | "">("");
  const [byHand, setByHand] = createSignal(false);
  const emptySearch = createEmptySearchWatch(Date.now());
  const [services, setServices] = createSignal<WirelessService[]>([]);
  const [searchError, setSearchError] = createSignal("");
  const [qr, setQr] = createSignal<PairingQr | null>(null);
  let connectInput!: HTMLInputElement;
  let codeInput!: HTMLInputElement;
  const [error, setError] = createSignal<{ step: Step; text: string } | null>(null);

  // Why a button is disabled, empty when it is not.
  const pairMissing = () => {
    if (!isWirelessAddress(pairAddress())) return t("wifi.needAddress");
    return isPairingCode(code()) ? "" : t("wifi.needCode");
  };
  const connectMissing = () => isWirelessAddress(address()) ? "" : t("wifi.needAddress");
  // What a screen reader reads with a field: the failure, or what is missing.
  const described = (step: "pair" | "connect", missing: string) =>
    error()?.step === step ? `${step}-error` : missing ? `${step}-missing` : undefined;

  const message = (err: unknown) => err instanceof Error ? err.message : String(err);
  const found = () => services().filter((service) => !isInUse(service, props.devices));
  const nameOf = (service: WirelessService) =>
    props.known.find((known) => addressFor(known, [service]) === service.address)?.name ?? service.address;

  async function run(step: Step, work: () => Promise<unknown>, done: () => void): Promise<void> {
    if (busy()) return;
    setBusy(step);
    setError(null);
    try {
      await work();
      done();
    } catch (err) {
      setError({ step, text: message(err) });
    } finally {
      setBusy("");
    }
  }

  // Only the port is left to type, or nothing when the device connects by itself.
  function afterPairing(step: "pair" | "qr", pairedAddress: string): void {
    setPaired(step);
    if (!address()) setAddress(pairedAddress.replace(/:\d+$/, ":"));
    connectInput.focus();
  }

  function pair(event: Event): void {
    event.preventDefault();
    if (!busy()) setPaired("");
    const target = pairAddress().trim();
    void run("pair", () => props.onPair(target, code().trim()), () => afterPairing("pair", target));
  }

  function connect(event: Event): void {
    event.preventDefault();
    void run("connect", () => props.onConnect(address().trim()), () => props.onClose());
  }

  function connectTo(target: string): void {
    void run("found", () => props.onConnect(target), () => props.onClose());
  }

  function enterCode(target: string): void {
    setByHand(true);
    setPairAddress(target);
    codeInput.focus();
  }

  function reconnect(known: KnownDevice): void {
    const target = addressFor(known, services());
    if (target) connectTo(target);
    else setError({ step: "found", text: t("wifi.notFound", { name: known.name }) });
  }

  // The device that scanned the code now offers a service of that name.
  function answerScan(shown: PairingQr): void {
    const offer = services().find((service) => service.kind === "pairing" && service.name === shown.name);
    if (!offer) return;
    setQr(null);
    void run("qr", () => props.onPairQr(offer.address, shown.password), () => afterPairing("qr", offer.address));
  }

  let searching = false;
  async function search(): Promise<void> {
    if (searching) return;
    searching = true;
    try {
      setServices(await props.onSearch());
      setSearchError("");
      const shown = qr();
      if (shown && !busy()) answerScan(shown);
    } catch (err) {
      setServices([]);
      setSearchError(message(err));
    } finally {
      if (emptySearch(found().length, Date.now())) setByHand(true);
      searching = false;
    }
  }

  onMount(() => {
    void search();
    const timer = setInterval(() => void search(), SEARCH_MS);
    onCleanup(() => clearInterval(timer));
  });

  return (
    <AccessibleDialog label={t("wifi.title")} onClose={() => { if (!busy()) props.onClose(); }}>
      <section class="dialog">
        <h2>{t("wifi.title")}</h2>
        <div class="dialog-body">
          <section class="setting">
            <h3>{t("wifi.found")}</h3>
            <Show when={!searchError()} fallback={<p class="notice warn" role="status">{searchError()}</p>}>
              <Show when={found().length > 0} fallback={<p class="hint">{t("wifi.nothing")}</p>}>
                <ul class="found">
                  <For each={found()}>
                    {(service) => (
                      <li>
                        <span>
                          <strong>{nameOf(service)}</strong>
                          <small>{t(service.kind === "pairing" ? "wifi.waitsForCode" : "wifi.ready")}</small>
                        </span>
                        <Show
                          when={service.kind !== "pairing"}
                          fallback={(
                            <button class="btn" type="button" onClick={() => enterCode(service.address)}>
                              {t("wifi.enterCode")}
                            </button>
                          )}
                        >
                          <button
                            class="btn" type="button" disabled={!!busy()} onClick={() => connectTo(service.address)}
                            aria-label={t("wifi.connectNamed", { name: nameOf(service) })}
                          >
                            {t("wifi.connect")}
                          </button>
                        </Show>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </Show>
            <Show when={error()?.step === "found"}><p class="notice bad" role="alert">{error()?.text}</p></Show>
          </section>

          <section class="setting">
            <Show
              when={qr()}
              fallback={(
                <button
                  class="btn wide" type="button" disabled={!!busy() || !!searchError()}
                  onClick={() => void run("qr", async () => setQr(await props.onQr()), () => setPaired(""))}
                >
                  <Show when={busy() === "qr"}><Loader2 size={16} class="spinning" /></Show>
                  {t("wifi.qrButton")}
                </button>
              )}
            >
              {(shown) => (
                <>
                  {/* The button that was pressed is gone; this says what to do now. */}
                  <p class="hint" tabindex="-1" ref={(hint) => queueMicrotask(() => hint.focus())}>{t("wifi.qrHint")}</p>
                  {/* Four white squares around it, or a camera does not find it. */}
                  <svg class="qr" role="img" aria-label={t("wifi.qrLabel")} viewBox={`-4 -4 ${shown().size + 8} ${shown().size + 8}`}>
                    <rect x="-4" y="-4" width="100%" height="100%" fill="#fff" />
                    <path d={shown().path} fill="#000" />
                  </svg>
                </>
              )}
            </Show>
            <Show when={error()?.step === "qr"}><p class="notice bad" role="alert">{error()?.text}</p></Show>
            <Show when={paired() === "qr"}><p class="notice ok" role="status">{t("wifi.paired")}</p></Show>
          </section>

          <Show when={props.known.length > 0}>
            <section class="setting">
              <h3>{t("wifi.remembered")}</h3>
              <ul class="found">
                <For each={props.known}>
                  {(known) => (
                    <li>
                      <span>
                        <strong>{known.name}</strong>
                        <Show when={isConnected(known, props.devices)}><small>{t("state.connected")}</small></Show>
                      </span>
                      <Show when={!isConnected(known, props.devices)}>
                        <button
                          class="btn" type="button" disabled={!!busy()} onClick={() => reconnect(known)}
                          aria-label={t("wifi.connectNamed", { name: known.name })}
                        >
                          {t("wifi.connect")}
                        </button>
                      </Show>
                      <button
                        class="btn quiet" type="button" disabled={!!busy()}
                        onClick={() => void run("found", () => props.onForget(known), () => {})}
                        aria-label={t("wifi.forgetNamed", { name: known.name })}
                      >
                        {t("wifi.forget")}
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>

          <details class="by-hand" open={byHand()} onToggle={(e) => setByHand(e.currentTarget.open)}>
            <summary>{t("wifi.byHand")}</summary>
            <form onSubmit={pair}>
              <h3>{t("wifi.pairTitle")}</h3>
              <p class="hint">{t("wifi.pairHint")}</p>
              <div class="fields two">
                <label>
                  <span>{t("wifi.address")}</span>
                  <input
                    id="pair-address" inputmode="url" autocomplete="off" spellcheck={false} placeholder="192.168.1.20:37123"
                    value={pairAddress()} onInput={(e) => setPairAddress(e.currentTarget.value)}
                    aria-describedby={described("pair", pairMissing())}
                    aria-invalid={error()?.step === "pair" || (!!pairAddress() && !isWirelessAddress(pairAddress()))}
                  />
                </label>
                <label>
                  <span>{t("wifi.code")}</span>
                  <input
                    ref={codeInput} id="pair-code" inputmode="numeric" autocomplete="off" maxlength={6} placeholder="123456"
                    value={code()} onInput={(e) => setCode(e.currentTarget.value)}
                    aria-describedby={described("pair", pairMissing())}
                    aria-invalid={error()?.step === "pair" || (!!code() && !isPairingCode(code()))}
                  />
                </label>
              </div>
              <Show when={error()?.step === "pair"}><p class="notice bad" id="pair-error" role="alert">{error()?.text}</p></Show>
              <Show when={paired() === "pair"}><p class="notice ok" role="status">{t("wifi.paired")}</p></Show>
              <Show when={pairMissing()}><p class="hint" id="pair-missing">{pairMissing()}</p></Show>
              <button class="btn" type="submit" disabled={!!busy() || !!pairMissing()} aria-describedby={described("pair", pairMissing())}>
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
                    aria-describedby={described("connect", connectMissing())}
                    aria-invalid={error()?.step === "connect" || (!!address() && !!connectMissing())}
                  />
                </label>
              </div>
              <Show when={error()?.step === "connect"}><p class="notice bad" id="connect-error" role="alert">{error()?.text}</p></Show>
              <Show when={connectMissing()}><p class="hint" id="connect-missing">{connectMissing()}</p></Show>
            </form>
          </details>
        </div>
        <div class="dialog-actions">
          <button class="btn" type="button" onClick={() => props.onClose()} disabled={!!busy()}>{t("wifi.close")}</button>
          <Show when={byHand()}>
            <button
              class="btn primary" type="submit" form="wireless-connect" disabled={!!busy() || !!connectMissing()}
              aria-describedby={described("connect", connectMissing())}
            >
              <Show when={busy() === "connect"}><Loader2 size={16} class="spinning" /></Show>
              {t("wifi.connect")}
            </button>
          </Show>
        </div>
      </section>
    </AccessibleDialog>
  );
}
