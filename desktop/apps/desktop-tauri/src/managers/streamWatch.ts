import type { DeviceBasic } from "../types";
import { isSessionActive, isWirelessSerial } from "./deviceView";

// Follows the pictures from one look at the device list to the next: which
// ended by themselves, and which device should start by itself. A device gets
// one start for each time it appears.
export function createStreamWatch() {
  // These get no start by themselves until they were away.
  const held = new Set<string>();
  const running = new Map<string, { name: string; wireless: boolean }>();
  // Stopped by the user and maybe still on their way down.
  const stopping = new Set<string>();

  function started(deviceId: string): void {
    held.add(deviceId);
    stopping.delete(deviceId);
  }

  function stopped(deviceId: string): void {
    held.add(deviceId);
    running.delete(deviceId);
    stopping.add(deviceId);
  }

  function look(
    devices: readonly DeviceBasic[],
    wanted: (device: DeviceBasic) => boolean,
    ready: (device: DeviceBasic) => boolean,
  ): { ended: string[]; start?: DeviceBasic } {
    const byId = new Map(devices.map((device) => [device.deviceId, device]));
    const active = (device?: DeviceBasic) => device !== undefined && isSessionActive(device.streamState);
    for (const id of stopping) if (!active(byId.get(id))) stopping.delete(id);
    const ended: string[] = [];
    for (const [id, was] of running) {
      const device = byId.get(id);
      if (active(device)) continue;
      running.delete(id);
      // A pulled cable is the user's own doing, a lost Wi-Fi is not.
      if (device || was.wireless) ended.push(was.name);
    }
    for (const id of held) if (!byId.has(id)) held.delete(id);
    for (const device of devices) {
      if (!active(device) || stopping.has(device.deviceId)) continue;
      held.add(device.deviceId);
      running.set(device.deviceId, { name: device.model, wireless: isWirelessSerial(device.serial) });
    }
    // One at a time: the next look takes the next one.
    const start = devices.find((device) => !held.has(device.deviceId) && !active(device) && wanted(device) && ready(device));
    if (start) held.add(start.deviceId);
    return { ended, start };
  }

  return { started, stopped, look };
}
