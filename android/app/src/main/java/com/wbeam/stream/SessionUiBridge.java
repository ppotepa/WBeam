package com.wbeam.stream;

import android.content.Context;
import android.widget.Toast;

import org.json.JSONObject;

/**
 * Bridges StreamSessionController callback contract with UI/domain delegates.
 */
public final class SessionUiBridge implements StreamSessionController.Callbacks {
    @FunctionalInterface
    public interface StatusUpdater {
        void update(String state, String info, long bps);
    }

    @FunctionalInterface
    public interface DaemonStatusConsumer {
        void accept(JSONObject status);
    }

    @FunctionalInterface
    public interface ApiFailureHandler {
        void onFailure(String prefix, boolean userAction, Exception e);
    }

    private final Context context;
    private final StatusUpdater statusUpdater;
    private final DaemonStatusConsumer daemonStatusConsumer;
    private final Runnable stopLiveView;
    private final ApiFailureHandler apiFailureHandler;

    public SessionUiBridge(
            Context context,
            StatusUpdater statusUpdater,
            DaemonStatusConsumer daemonStatusConsumer,
            Runnable stopLiveView,
            ApiFailureHandler apiFailureHandler
    ) {
        this.context = context;
        this.statusUpdater = statusUpdater;
        this.daemonStatusConsumer = daemonStatusConsumer;
        this.stopLiveView = stopLiveView;
        this.apiFailureHandler = apiFailureHandler;
    }

    @Override
    public void onStatus(String state, String info, long bps) {
        statusUpdater.update(state, info, bps);
    }

    @Override
    public void onDaemonStatusJson(JSONObject status) {
        daemonStatusConsumer.accept(status);
    }

    @Override
    public void stopLiveView() {
        stopLiveView.run();
    }

    @Override
    public void showToast(String msg, boolean longToast) {
        Toast.makeText(
                context,
                msg,
                longToast ? Toast.LENGTH_LONG : Toast.LENGTH_SHORT
        ).show();
    }

    @Override
    public void handleApiFailure(String prefix, boolean userAction, Exception e) {
        apiFailureHandler.onFailure(prefix, userAction, e);
    }
}
