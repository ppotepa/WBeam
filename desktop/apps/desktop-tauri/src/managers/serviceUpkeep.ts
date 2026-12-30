import { createSignal } from "solid-js";

// After a package update the old service is still the one that runs. One restart
// by itself for each pair of versions puts that right without a question.
export function createServiceUpkeep(upgrade: () => Promise<unknown>) {
  const tried = new Set<string>();
  const [busy, setBusy] = createSignal(false);

  // `versions` names both when they differ, and is empty when they match.
  async function look(versions: string, pictureRunning: boolean, ready: boolean): Promise<void> {
    if (!versions || pictureRunning || !ready || busy() || tried.has(versions)) return;
    tried.add(versions);
    setBusy(true);
    try {
      await upgrade();
    } finally {
      setBusy(false);
    }
  }

  // Whether the user has to press the button after all.
  const asks = (versions: string, pictureRunning: boolean) =>
    versions !== "" && !busy() && (pictureRunning || tried.has(versions));

  return { look, asks, busy };
}
