package com.wbeam.ui;

public final class HostOfflineFlowCoordinator {
    public interface Hooks {
        void applyDisconnectedDaemonState();
        void updateOfflineUiState();
        void updateStatus(String state, String info, long bps);
    }

    private HostOfflineFlowCoordinator() {
    }

    public static void handle(
            boolean wasReachable,
            Exception e,
            String errorState,
            Hooks hooks
    ) {
        hooks.applyDisconnectedDaemonState();
        hooks.updateOfflineUiState();
        if (!wasReachable) {
            return;
        }
        String shortError = ErrorTextUtil.shortError(e);
        hooks.updateStatus(errorState, "Host API offline: " + shortError, 0);
    }
}
