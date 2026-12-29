package com.wbeam.ui;

import org.json.JSONObject;

public final class MainActivityDaemonStatusCoordinator {
    public interface TransportProbeStarter {
        void start();
    }

    @SuppressWarnings("java:S1104")
    public static final class Input {
        private boolean reachable;
        private String state;
        private String lastError;
        private String service;
        private JSONObject metrics;
        private boolean handshakeResolved;
        private boolean requiresTransportProbeNow;

        public boolean isReachable() {
            return reachable;
        }

        public void setReachable(boolean reachable) {
            this.reachable = reachable;
        }

        public String getState() {
            return state;
        }

        public void setState(String state) {
            this.state = state;
        }

        public String getLastError() {
            return lastError;
        }

        public void setLastError(String lastError) {
            this.lastError = lastError;
        }

        public String getService() {
            return service;
        }

        public void setService(String service) {
            this.service = service;
        }

        public JSONObject getMetrics() {
            return metrics;
        }

        public void setMetrics(JSONObject metrics) {
            this.metrics = metrics;
        }

        public boolean isHandshakeResolved() {
            return handshakeResolved;
        }

        public void setHandshakeResolved(boolean handshakeResolved) {
            this.handshakeResolved = handshakeResolved;
        }

        public boolean isRequiresTransportProbeNow() {
            return requiresTransportProbeNow;
        }

        public void setRequiresTransportProbeNow(boolean requiresTransportProbeNow) {
            this.requiresTransportProbeNow = requiresTransportProbeNow;
        }
    }

    @SuppressWarnings("java:S1104")
    public static final class Output {
        private boolean handshakeResolved;
        private String hostStatsLine;

        public boolean isHandshakeResolved() {
            return handshakeResolved;
        }

        public void setHandshakeResolved(boolean handshakeResolved) {
            this.handshakeResolved = handshakeResolved;
        }

        public String getHostStatsLine() {
            return hostStatsLine;
        }

        public void setHostStatsLine(String hostStatsLine) {
            this.hostStatsLine = hostStatsLine;
        }
    }

    private MainActivityDaemonStatusCoordinator() {
    }

    public static Output process(
            Input input,
            TransportProbeStarter transportProbeStarter,
            Runnable stopLiveView
    ) {
        Output output = new Output();
        output.setHandshakeResolved(StatusPollerUiUpdateCoordinator.resolveHandshake(
                input.isHandshakeResolved(),
                input.getService()
        ));
        StatusPollerUiUpdateCoordinator.maybeStartTransportProbe(
                input.isRequiresTransportProbeNow(),
                transportProbeStarter::start
        );
        if (StatusPollerUiUpdateCoordinator.shouldStopLiveViewForDaemonState(input.getState())) {
            stopLiveView.run();
        }
        output.setHostStatsLine(
                StatusPollerUiUpdateCoordinator.buildStatsLine(input.getMetrics(), input.getLastError())
        );
        return output;
    }
}
