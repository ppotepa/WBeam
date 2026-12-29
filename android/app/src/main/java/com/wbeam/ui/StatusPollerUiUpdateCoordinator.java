package com.wbeam.ui;

import org.json.JSONObject;

public final class StatusPollerUiUpdateCoordinator {
    private StatusPollerUiUpdateCoordinator() {
    }

    public static boolean resolveHandshake(boolean handshakeResolved, String service) {
        return handshakeResolved || !"-".equals(service);
    }

    public static void maybeStartTransportProbe(boolean requiresProbe, Runnable starter) {
        if (requiresProbe) {
            starter.run();
        }
    }

    public static String buildStatsLine(JSONObject metrics, String lastError) {
        if (metrics == null) {
            return null;
        }
        return MainActivityStatusPresenter.buildHostStatsLine(
                metrics.optLong("frame_in", 0),
                metrics.optLong("frame_out", 0),
                metrics.optLong("drops", 0),
                metrics.optLong("reconnects", 0),
                metrics.optLong("bitrate_actual_bps", 0),
                lastError
        );
    }

    public static boolean shouldStopLiveViewForDaemonState(String state) {
        return !"STREAMING".equals(state)
                && !"STARTING".equals(state)
                && !"RECONNECTING".equals(state);
    }
}
