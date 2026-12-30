// Mirrors the native check, which stays the authority.
export function isWirelessAddress(value: string): boolean {
  const match = /^([A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?):(\d{1,5})$/.exec(value.trim());
  if (!match) return false;
  const port = Number(match[2]);
  return port >= 1 && port <= 65535;
}

export function isPairingCode(value: string): boolean {
  return /^\d{6}$/.test(value.trim());
}

/** How long the search stays empty before the typed way opens by itself. */
export const BY_HAND_AFTER_MS = 10_000;

/** Says so only once: who closes that part again keeps it closed. */
export function createEmptySearchWatch(openedAt: number): (found: number, now: number) => boolean {
  let emptySince = openedAt;
  let said = false;
  return (found, now) => {
    if (found > 0) emptySince = now;
    if (said || now - emptySince < BY_HAND_AFTER_MS) return false;
    said = true;
    return true;
  };
}
