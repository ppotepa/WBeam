package com.wbeam.ui;

import android.os.SystemClock;
import android.util.Log;

import com.wbeam.ui.state.MainStatusState;

public final class MainStatusCoordinator {
    private MainStatusCoordinator() {
    }

    @SuppressWarnings("java:S107")
    public static void updateStatus(
            String state,
            String info,
            long bps,
            String stateIdle,
            String stateError,
            MainStatusState statusState,
            String logTag
    ) {
        MainActivityStatusTracker.UpdateResult next = MainActivityStatusTracker.update(
                MainActivityStatusTracker.UpdateInput.create()
                        .setState(state)
                        .setInfo(info)
                        .setBps(bps)
                        .setDefaultState(stateIdle)
                        .setErrorState(stateError)
                        .setNowMs(SystemClock.elapsedRealtime())
                        .setCriticalLogStaleMs(30_000L)
                        .setLastCriticalErrorInfo(statusState.getCriticalErrorInfo())
                        .setLastCriticalErrorLogAtMs(statusState.getCriticalErrorLogAtMs())
        );
        statusState.setUiState(next.getState());
        statusState.setUiInfo(next.getInfo());
        statusState.setCriticalErrorInfo(next.getCriticalErrorInfo());
        statusState.setCriticalErrorLogAtMs(next.getCriticalErrorLogAtMs());
        if (next.shouldLogCritical()) {
            Log.e(logTag, next.getCriticalLogLine());
        }
    }

    public static void updateStatsLine(
            MainStatusState statusState,
            String line
    ) {
        statusState.setStatsLine(MainActivityStatusPresenter.normalizeStatsLine(line));
    }
}
