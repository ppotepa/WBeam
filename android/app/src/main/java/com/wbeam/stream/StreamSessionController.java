package com.wbeam.stream;

import android.os.Handler;

import com.wbeam.api.HostApiClient;

import org.json.JSONObject;

import java.util.concurrent.ExecutorService;

/**
 * Ends the stream session when the user asks to; only the computer starts one.
 * All API calls are dispatched on the ioExecutor; results are delivered
 * back to the UI thread via the Callbacks interface.
 */
public final class StreamSessionController {

    private final Handler         uiHandler;
    private final ExecutorService ioExecutor;
    private final Callbacks       callbacks;

    /** Callback interface — implemented by MainActivity. */
    public interface Callbacks {
        /** Current UI state: update status bar. */
        void onStatus(String state, String info, long bps);

        /** Raw daemon status JSON received — forward to StatusPoller for state update. */
        void onDaemonStatusJson(JSONObject status);

        /** Stop the live view (player + media player). */
        void stopLiveView();

        /** Show a toast. */
        void showToast(String msg, boolean longToast);

        /** Log an error line to the live log and update status. */
        void handleApiFailure(String prefix, boolean userAction, Exception e);
    }

    public StreamSessionController(
            Handler uiHandler,
            ExecutorService ioExecutor,
            Callbacks callbacks
    ) {
        this.uiHandler  = uiHandler;
        this.ioExecutor = ioExecutor;
        this.callbacks  = callbacks;
    }

    // ── Public API ────────────────────────────────────────────────────────────

    /**
     * Request the host daemon to stop streaming.
     */
    public void requestStop(boolean userAction) {
        ioExecutor.execute(() -> {
            try {
                JSONObject status = HostApiClient.apiRequestWithRetry(
                        "POST", "/stop", new JSONObject(), HostApiClient.API_RETRY_ATTEMPTS);
                uiHandler.post(() -> {
                    callbacks.stopLiveView();
                    callbacks.onDaemonStatusJson(status);
                    callbacks.onStatus("idle", "stream stopped", 0);
                    if (userAction) {
                        callbacks.showToast("Disconnected", false);
                    }
                });
            } catch (Exception e) {
                uiHandler.post(() -> callbacks.handleApiFailure("stop failed", userAction, e));
            }
        });
    }
}
