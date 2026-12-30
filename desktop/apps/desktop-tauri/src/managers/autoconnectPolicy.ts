import {
  resolveExtendBackend, resolveSupportedBackend, type ProbeCapabilities, type SupportedCaptureBackend,
} from "./backendPolicy";
import { t } from "../i18n";

export type AutoConnectDecision = {
  backend: SupportedCaptureBackend | null;
  reason: string;
};

// Do not advertise multi-device Wayland Portal until real concurrent session
// support is verified. EVDI is selected for multi-device when it is available.
export function decideAutoConnectBackend(
  probe: ProbeCapabilities,
  deviceCount: number,
): AutoConnectDecision {
  if (deviceCount < 1) return { backend: null, reason: t("many.none") };
  const evdi = resolveSupportedBackend("evdi", probe);
  if (deviceCount > 1) {
    if (evdi) return { backend: evdi, reason: "" };
    return { backend: null, reason: t("many.needsDriver") };
  }
  const backend = resolveExtendBackend("auto", probe);
  if (!backend) {
    return { backend: null, reason: t("many.noBackend") };
  }
  return { backend, reason: "" };
}
