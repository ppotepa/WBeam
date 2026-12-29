package com.wbeam.stream;

import android.content.Context;

import org.json.JSONObject;

public final class SessionUiBridgeFactory {
    public interface UiStatusSink {
        void onStatus(String state, String info, long bps);
    }

    public interface ApiFailureHandler {
        void onFailure(String prefix, boolean userAction, Exception e);
    }

    private SessionUiBridgeFactory() {
    }

    public static SessionUiBridge create(
            Context context,
            UiStatusSink uiStatusSink,
            SessionUiBridge.DaemonStatusConsumer daemonStatusConsumer,
            Runnable stopLiveView,
            ApiFailureHandler apiFailureHandler
    ) {
        return new SessionUiBridge(
                context,
                uiStatusSink::onStatus,
                daemonStatusConsumer,
                stopLiveView,
                apiFailureHandler::onFailure
        );
    }
}
