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
  // Have the ports set up, so that the app opened by itself finds the computer.
  // By serial: adb sets ports up for a connection, not for a device.
  const prepared = new Set<string>();
  // Devices without USB debugging that were switched over by themselves.
  const asked = new Set<string>();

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
  ): { ended: string[]; prepare: DeviceBasic[]; connect: DeviceBasic[]; start?: DeviceBasic } {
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
    for (const serial of prepared) if (!devices.some((device) => device.serial === serial)) prepared.delete(serial);
    // A start sets the ports up itself.
    // Over a cable without USB debugging there are no ports to set up.
    const prepare = devices.filter((device) => !device.usbState && device.apkInstalled
      && device !== start && !prepared.has(device.serial));
    for (const device of prepare) prepared.add(device.serial);
    if (start) prepared.add(start.serial);
    // Without USB debugging the cable is switched over first; the start follows
    // when the app answers.
    for (const id of asked) if (!byId.has(id)) asked.delete(id);
    const connect = devices.filter((device) => device.usbState === "available" && !asked.has(device.deviceId) && wanted(device));
    for (const device of connect) asked.add(device.deviceId);
    return { ended, prepare: prepare.filter((device) => !active(device)), connect, start };
  }

  return { started, stopped, look };
}
