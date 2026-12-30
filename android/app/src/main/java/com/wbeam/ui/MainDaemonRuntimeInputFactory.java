package com.wbeam.ui;

import com.wbeam.ui.state.MainDaemonState;
import com.wbeam.ui.state.MainUiState;

import org.json.JSONObject;

public final class MainDaemonRuntimeInputFactory {
    private MainDaemonRuntimeInputFactory() {
    }

    @SuppressWarnings("java:S107")
    public static MainDaemonRuntimeCoordinator.StatusInput createStatusInput(
            boolean reachable,
            String hostName,
            String state,
            long runId,
            String lastError,
            long uptimeSec,
            String service,
            String buildRevision,
            JSONObject metrics
    ) {
        MainDaemonRuntimeCoordinator.StatusInput input =
                new MainDaemonRuntimeCoordinator.StatusInput();
        input.setReachable(reachable);
        input.setHostName(hostName);
        input.setState(state);
        input.setRunId(runId);
        input.setLastError(lastError);
        input.setUptimeSec(uptimeSec);
        input.setService(service);
        input.setBuildRevision(buildRevision);
        input.setMetrics(metrics);
        return input;
    }

    @SuppressWarnings("java:S107")
    public static MainDaemonRuntimeCoordinator.StatusContext createStatusContext(
            MainDaemonState daemon,
            MainUiState uiState,
            MainDaemonRuntimeCoordinator.UiTask stopLiveViewTask,
            MainDaemonRuntimeCoordinator.UiTask refreshUiTask,
            MainDaemonRuntimeCoordinator.StatsSink statsSink,
            MainDaemonRuntimeCoordinator.PerfHudSink perfHudSink
    ) {
        MainDaemonRuntimeCoordinator.StatusContext context =
                new MainDaemonRuntimeCoordinator.StatusContext();
        context.setDaemon(daemon);
        context.setUiState(uiState);
        context.setStopLiveViewTask(stopLiveViewTask);
        context.setRefreshUiTask(refreshUiTask);
        context.setStatsSink(statsSink);
        context.setPerfHudSink(perfHudSink);
        return context;
    }

    @SuppressWarnings("java:S107")
    public static MainDaemonRuntimeCoordinator.OfflineContext createOfflineContext(
            MainDaemonState daemon,
            MainUiState uiState,
            String stateError,
            MainDaemonRuntimeCoordinator.UiTask stopLiveViewTask,
            MainDaemonRuntimeCoordinator.UiTask updatePerfHudUnavailableTask,
            MainDaemonRuntimeCoordinator.UiTask refreshConnectionScreenTask,
            MainDaemonRuntimeCoordinator.UiStatusSink uiStatusSink
    ) {
        MainDaemonRuntimeCoordinator.OfflineContext context =
                new MainDaemonRuntimeCoordinator.OfflineContext();
        context.setDaemon(daemon);
        context.setUiState(uiState);
        context.setStateError(stateError);
        context.setStopLiveViewTask(stopLiveViewTask);
        context.setUpdatePerfHudUnavailableTask(updatePerfHudUnavailableTask);
        context.setRefreshConnectionScreenTask(refreshConnectionScreenTask);
        context.setUiStatusSink(uiStatusSink);
        return context;
    }
}
