// The panel's own yes-or-no settings. All of them are off until the user turns
// them on.
export type PanelFlag = "background" | "releaseCheck";

type Storage = Pick<globalThis.Storage, "getItem" | "setItem">;

const storageKey = (flag: PanelFlag) => `wbeam.${flag}.v1`;

export function loadFlag(flag: PanelFlag, storage: Storage = globalThis.localStorage): boolean {
  try {
    return storage.getItem(storageKey(flag)) === "true";
  } catch {
    return false;
  }
}

export function saveFlag(flag: PanelFlag, on: boolean, storage: Storage = globalThis.localStorage): void {
  try {
    storage.setItem(storageKey(flag), String(on));
  } catch {
    // Without storage the choice lasts until the window closes.
  }
}
