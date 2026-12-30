import type { DeviceBasic, WirelessService } from "../types";
import { isWirelessSerial } from "./deviceView";

// Devices that were connected over Wi-Fi, so that they can be connected again.
// The serial is the address, or the mDNS name that adb connected by itself.
export type KnownDevice = { id: string; name: string; serial: string };

type Storage = Pick<globalThis.Storage, "getItem" | "setItem">;
const STORAGE_KEY = "wbeam.wifi.v1";

const host = (address: string) => address.slice(0, address.lastIndexOf(":"));

export function loadKnownDevices(storage: Storage = globalThis.localStorage): KnownDevice[] {
  try {
    const saved: unknown = JSON.parse(storage.getItem(STORAGE_KEY) ?? "[]");
    return Array.isArray(saved)
      ? saved.filter((item): item is KnownDevice =>
        typeof item?.id === "string" && typeof item.name === "string" && typeof item.serial === "string")
      : [];
  } catch {
    return [];
  }
}

function save(list: KnownDevice[], storage: Storage): KnownDevice[] {
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify(list));
  } catch {
    // Without storage the list lasts until the window closes.
  }
  return list;
}

export function rememberDevices(
  devices: readonly DeviceBasic[], storage: Storage = globalThis.localStorage,
): KnownDevice[] {
  const known = loadKnownDevices(storage);
  let changed = false;
  for (const device of devices) {
    if (!isWirelessSerial(device.serial)) continue;
    const entry = { id: device.deviceId, name: device.model, serial: device.serial };
    const index = known.findIndex((item) => item.id === entry.id);
    if (index >= 0 && known[index].serial === entry.serial && known[index].name === entry.name) continue;
    if (index >= 0) known[index] = entry;
    else known.push(entry);
    changed = true;
  }
  return changed ? save(known, storage) : known;
}

export function forgetDevice(id: string, storage: Storage = globalThis.localStorage): KnownDevice[] {
  return save(loadKnownDevices(storage).filter((item) => item.id !== id), storage);
}

export function isConnected(known: KnownDevice, devices: readonly DeviceBasic[]): boolean {
  return devices.some((device) => device.deviceId === known.id && isWirelessSerial(device.serial));
}

// Whether a service on the network is one of the connections that adb has.
export function isInUse(service: WirelessService, devices: readonly DeviceBasic[]): boolean {
  return devices.some((device) => device.serial === service.address || device.serial.startsWith(`${service.name}._`));
}

// Where to reconnect: ports change, so what the network shows now comes first.
export function addressFor(known: KnownDevice, services: readonly WirelessService[]): string | null {
  const name = known.serial.includes("._") ? known.serial.slice(0, known.serial.indexOf("._")) : "";
  const open = services.filter((service) => service.kind !== "pairing");
  const found = open.find((service) => service.name === name)
    ?? open.find((service) => !name && host(service.address) === host(known.serial));
  return found?.address ?? (name ? null : known.serial);
}
