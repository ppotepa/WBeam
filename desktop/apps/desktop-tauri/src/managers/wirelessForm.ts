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
