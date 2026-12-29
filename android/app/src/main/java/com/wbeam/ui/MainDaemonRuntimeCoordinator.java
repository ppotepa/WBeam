package com.wbeam.ui;

import com.wbeam.startup.TransportProbeCoordinator;
import com.wbeam.ui.state.MainDaemonState;
import com.wbeam.ui.state.MainUiState;

import org.json.JSONObject;

public final class MainDaemonRuntimeCoordinator {
    public interface BoolProvider {
        boolean get();
    }

    public interface ProbeStarter {
        void start(boolean requiresProbe);
    }

    public interface UiStatusSink {
        void onStatus(String state, String info, long bps);
    }

    public interface UiTask {
        void run();
    }

    public interface StatsSink {
        void onStats(String line);
    }

    public interface PerfHudSink {
        void onMetrics(JSONObject metrics);
    }

    public static final class StatusInput {
        private boolean reachable;
        private String hostName;
        private String state;
        private long runId;
        private String lastError;
        private long uptimeSec;
        private String service;
        private String buildRevision;
        private JSONObject metrics;

        public boolean isReachable() {
            return reachable;
        }

        public void setReachable(boolean reachable) {
            this.reachable = reachable;
        }

        public String getHostName() {
            return hostName;
        }

        public void setHostName(String hostName) {
            this.hostName = hostName;
        }

        public String getState() {
            return state;
        }

        public void setState(String state) {
            this.state = state;
        }

        public long getRunId() {
            return runId;
        }

        public void setRunId(long runId) {
            this.runId = runId;
        }

        public String getLastError() {
            return lastError;
        }

        public void setLastError(String lastError) {
            this.lastError = lastError;
        }

        public long getUptimeSec() {
            return uptimeSec;
        }

        public void setUptimeSec(long uptimeSec) {
            this.uptimeSec = uptimeSec;
        }

        public String getService() {
            return service;
        }

        public void setService(String service) {
            this.service = service;
        }

        public String getBuildRevision() {
            return buildRevision;
        }

        public void setBuildRevision(String buildRevision) {
            this.buildRevision = buildRevision;
        }

        public JSONObject getMetrics() {
            return metrics;
        }

        public void setMetrics(JSONObject metrics) {
            this.metrics = metrics;
        }
    }

    public static final class StatusContext {
        private MainDaemonState daemon;
        private MainUiState uiState;
        private BoolProvider requiresTransportProbeNowProvider;
        private ProbeStarter probeStarter;
        private UiTask stopLiveViewTask;
        private UiTask refreshUiTask;
        private StatsSink statsSink;
        private PerfHudSink perfHudSink;

        public MainDaemonState getDaemon() {
            return daemon;
        }

        public void setDaemon(MainDaemonState daemon) {
            this.daemon = daemon;
        }

        public MainUiState getUiState() {
            return uiState;
        }

        public void setUiState(MainUiState uiState) {
            this.uiState = uiState;
        }

        public BoolProvider getRequiresTransportProbeNowProvider() {
            return requiresTransportProbeNowProvider;
        }

        public void setRequiresTransportProbeNowProvider(BoolProvider requiresTransportProbeNowProvider) {
            this.requiresTransportProbeNowProvider = requiresTransportProbeNowProvider;
        }

        public ProbeStarter getProbeStarter() {
            return probeStarter;
        }

        public void setProbeStarter(ProbeStarter probeStarter) {
            this.probeStarter = probeStarter;
        }

        public UiTask getStopLiveViewTask() {
            return stopLiveViewTask;
        }

        public void setStopLiveViewTask(UiTask stopLiveViewTask) {
            this.stopLiveViewTask = stopLiveViewTask;
        }

        public UiTask getRefreshUiTask() {
            return refreshUiTask;
        }

        public void setRefreshUiTask(UiTask refreshUiTask) {
            this.refreshUiTask = refreshUiTask;
        }

        public StatsSink getStatsSink() {
            return statsSink;
        }

        public void setStatsSink(StatsSink statsSink) {
            this.statsSink = statsSink;
        }

        public PerfHudSink getPerfHudSink() {
            return perfHudSink;
        }

        public void setPerfHudSink(PerfHudSink perfHudSink) {
            this.perfHudSink = perfHudSink;
        }
    }

    public static final class OfflineContext {
        private MainDaemonState daemon;
        private MainUiState uiState;
        private TransportProbeCoordinator transportProbe;
        private String stateError;
        private UiTask stopLiveViewTask;
        private UiTask updatePerfHudUnavailableTask;
        private UiTask refreshConnectionScreenTask;
        private UiStatusSink uiStatusSink;

        public MainDaemonState getDaemon() {
            return daemon;
        }

        public void setDaemon(MainDaemonState daemon) {
            this.daemon = daemon;
        }

        public MainUiState getUiState() {
            return uiState;
        }

        public void setUiState(MainUiState uiState) {
            this.uiState = uiState;
        }

        public TransportProbeCoordinator getTransportProbe() {
            return transportProbe;
        }

        public void setTransportProbe(TransportProbeCoordinator transportProbe) {
            this.transportProbe = transportProbe;
        }

        public String getStateError() {
            return stateError;
        }

        public void setStateError(String stateError) {
            this.stateError = stateError;
        }

        public UiTask getStopLiveViewTask() {
            return stopLiveViewTask;
        }

        public void setStopLiveViewTask(UiTask stopLiveViewTask) {
            this.stopLiveViewTask = stopLiveViewTask;
        }

        public UiTask getUpdatePerfHudUnavailableTask() {
            return updatePerfHudUnavailableTask;
        }

        public void setUpdatePerfHudUnavailableTask(UiTask updatePerfHudUnavailableTask) {
            this.updatePerfHudUnavailableTask = updatePerfHudUnavailableTask;
        }

        public UiTask getRefreshConnectionScreenTask() {
            return refreshConnectionScreenTask;
        }

        public void setRefreshConnectionScreenTask(UiTask refreshConnectionScreenTask) {
            this.refreshConnectionScreenTask = refreshConnectionScreenTask;
        }

        public UiStatusSink getUiStatusSink() {
            return uiStatusSink;
        }

        public void setUiStatusSink(UiStatusSink uiStatusSink) {
            this.uiStatusSink = uiStatusSink;
        }
    }

    private MainDaemonRuntimeCoordinator() {
    }

    public static void onStatusUpdate(StatusInput input, StatusContext context) {
        MainDaemonState daemon = context.getDaemon();
        MainUiState uiState = context.getUiState();
        boolean prevReachable = daemon.reachable;
        String prevHostName = daemon.hostName;
        String prevState = daemon.state;
        String prevLastError = daemon.lastError;
        long prevRunId = daemon.runId;
        String prevService = daemon.service;
        String prevBuildRevision = daemon.buildRevision;
        boolean prevHandshakeResolved = uiState.handshakeResolved;

        daemon.applySnapshot(
                input.isReachable(),
                input.getHostName(),
                input.getState(),
                input.getLastError(),
                input.getRunId(),
                input.getUptimeSec(),
                input.getService(),
                input.getBuildRevision()
        );
        MainActivityDaemonStatusCoordinator.Input daemonInput =
                new MainActivityDaemonStatusCoordinator.Input();
        daemonInput.setReachable(input.isReachable());
        daemonInput.setState(input.getState());
        daemonInput.setLastError(input.getLastError());
        daemonInput.setService(input.getService());
        daemonInput.setMetrics(input.getMetrics());
        daemonInput.setHandshakeResolved(context.getUiState().handshakeResolved);
        daemonInput.setRequiresTransportProbeNow(context.getRequiresTransportProbeNowProvider().get());

        MainActivityDaemonStatusCoordinator.Output output =
                MainActivityDaemonStatusCoordinator.process(
                        daemonInput,
                        () -> context.getProbeStarter().start(
                                context.getRequiresTransportProbeNowProvider().get()
                        ),
                        context.getStopLiveViewTask()::run
                );
        uiState.handshakeResolved = output.isHandshakeResolved();

        boolean daemonCoreChanged = prevReachable != daemon.reachable
                || !sameText(prevHostName, daemon.hostName)
                || !sameText(prevState, daemon.state)
                || !sameText(prevLastError, daemon.lastError)
                || prevRunId != daemon.runId
                || !sameText(prevService, daemon.service)
                || !sameText(prevBuildRevision, daemon.buildRevision);
        boolean handshakeChanged = prevHandshakeResolved != uiState.handshakeResolved;
        boolean hasStatsUpdate = output.getHostStatsLine() != null;
        boolean hasMetricsUpdate = input.getMetrics() != null;

        if (daemonCoreChanged || handshakeChanged || hasStatsUpdate || hasMetricsUpdate) {
            context.getRefreshUiTask().run();
        }
        if (hasStatsUpdate) {
            context.getStatsSink().onStats(output.getHostStatsLine());
        }
        if (hasMetricsUpdate) {
            context.getPerfHudSink().onMetrics(input.getMetrics());
        }
    }

    public static void onOffline(boolean wasReachable, Exception error, OfflineContext context) {
        HostOfflineFlowCoordinator.handle(
                wasReachable,
                error,
                context.getStateError(),
                HostOfflineHooksFactory.create(
                        () -> {
                            context.getDaemon().markDisconnected();
                            context.getStopLiveViewTask().run();
                            context.getUiState().handshakeResolved = false;
                            context.getTransportProbe().markWaitingForControlLink();
                        },
                        () -> {
                            context.getUpdatePerfHudUnavailableTask().run();
                            context.getRefreshConnectionScreenTask().run();
                        },
                        context.getUiStatusSink()::onStatus
                )
        );
    }

    private static boolean sameText(String left, String right) {
        return left == null ? right == null : left.equals(right);
    }
}
