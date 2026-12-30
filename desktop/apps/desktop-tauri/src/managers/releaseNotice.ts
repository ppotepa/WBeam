// A late answer must not bring back what the user has just switched off.
export async function lookForRelease<T>(wanted: () => boolean, ask: () => Promise<T | null>, show: (found: T | null) => void) {
  if (!wanted()) return show(null);
  const found = await ask();
  if (wanted()) show(found);
}
