package com.wbeam.ui;

public final class HostOfflineHooksFactory {
    @FunctionalInterface
    public interface DisconnectedStateHandler {
        void apply();
    }

    @FunctionalInterface
    public interface OfflineUiHandler {
        void apply();
    }

    @FunctionalInterface
    public interface StatusUpdateHandler {
        void update(String state, String info, long bps);
    }

    private HostOfflineHooksFactory() {
    }

    public static HostOfflineFlowCoordinator.Hooks create(
            DisconnectedStateHandler disconnectedStateHandler,
            OfflineUiHandler offlineUiHandler,
            StatusUpdateHandler statusUpdateHandler
    ) {
        return new HostOfflineFlowCoordinator.Hooks() {
            @Override
            public void applyDisconnectedDaemonState() {
                disconnectedStateHandler.apply();
            }

            @Override
            public void updateOfflineUiState() {
                offlineUiHandler.apply();
            }

            @Override
            public void updateStatus(String state, String info, long bps) {
                statusUpdateHandler.update(state, info, bps);
            }
        };
    }
}
