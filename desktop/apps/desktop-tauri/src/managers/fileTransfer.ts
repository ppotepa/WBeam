import { createSignal } from "solid-js";
import type { Transfer } from "../types";
import type { HostApiManager } from "./hostApiManager";

type Api = Pick<HostApiManager, "sendFiles" | "filesStatus" | "cancelFiles" | "pickFiles">;
type Point = { x: number; y: number };

// What the window says about files dragged over it.
export type FileDrag =
  | { type: "enter" | "drop"; paths: string[]; position: Point }
  | { type: "over"; position: Point }
  | { type: "leave" };

const NOTHING: Transfer = { running: false, name: "", percent: null, done: 0, total: 0, arrived: [], error: "" };

// Files on their way to the devices, one transfer for each.
export function createFileTransfers(api: Api, everyMs = 500) {
  const [transfers, setTransfers] = createSignal<Record<string, Transfer>>({});
  // The device that a drop would go to now.
  const [dropOn, setDropOn] = createSignal("");
  const watched = new Set<string>();

  const keep = (serial: string, next: Transfer) => setTransfers((prev) => ({ ...prev, [serial]: next }));
  const failed = (serial: string, err: unknown) =>
    keep(serial, { ...NOTHING, error: err instanceof Error ? err.message : String(err) });

  async function watch(serial: string): Promise<void> {
    if (watched.has(serial)) return;
    watched.add(serial);
    try {
      for (;;) {
        const next = await api.filesStatus(serial);
        keep(serial, next);
        if (!next.running) break;
        await new Promise((resolve) => setTimeout(resolve, everyMs));
      }
    } catch (err) {
      failed(serial, err);
    } finally {
      watched.delete(serial);
    }
  }

  async function send(serial: string, paths: string[]): Promise<void> {
    if (paths.length === 0) return;
    try {
      await api.sendFiles(serial, paths);
    } catch (err) {
      failed(serial, err);
      return;
    }
    await watch(serial);
  }

  async function pick(serial: string): Promise<void> {
    try {
      await send(serial, await api.pickFiles());
    } catch (err) {
      failed(serial, err);
    }
  }

  // Beside the cards, a drop still has one place to go when there is one device.
  async function drag(event: FileDrag, cardAt: (at: Point) => string | undefined, serials: readonly string[]): Promise<void> {
    const card = event.type === "leave" ? undefined : cardAt(event.position);
    // A card that is not among `serials` takes no files, and no other one takes its drop.
    const target = event.type === "leave" ? ""
      : card === undefined ? (serials.length === 1 ? serials[0] : "")
      : serials.includes(card) ? card : "";
    setDropOn(event.type === "drop" ? "" : target);
    if (event.type === "drop" && target) await send(target, event.paths);
  }

  function cancel(serial: string): void {
    void api.cancelFiles(serial).catch((err) => failed(serial, err));
  }

  function dismiss(serial: string): void {
    setTransfers((prev) => Object.fromEntries(Object.entries(prev).filter(([key]) => key !== serial)));
  }

  return { transfers, dropOn, send, pick, drag, cancel, dismiss };
}
