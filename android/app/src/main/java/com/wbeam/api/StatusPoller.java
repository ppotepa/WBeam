package com.wbeam.api;

import android.os.Handler;
import android.os.SystemClock;
import android.util.Log;

import org.json.JSONObject;

import java.util.Locale;
import java.util.concurrent.ExecutorService;

/** Polls the daemon's /status, and now and then /health for its version. */
public final class StatusPoller {

    private static final String TAG = "WBeamStatusPoller";

    // Keep reconnect/startup fast, but use battery-friendlier cadence otherwise.
    private static final long STATUS_POLL_RECONNECT_MS     = 200L;
    private static final long STATUS_POLL_RECONNECT_MAX_MS = 2_000L;
    private static final long STATUS_POLL_STREAMING_MS     = 1_200L;
    private static final long STATUS_POLL_IDLE_MS          = 3_000L;
    /** Short, so that the app connects as soon as the computer has set up the port again. */
    private static final long STATUS_POLL_OFFLINE_MS       = 1_000L;
    /** After a failed poll that has not taken the computer offline yet. */
    private static final long STATUS_POLL_FAILING_MS       = 1_000L;
    // /health is mostly static (service + revision), so keep it much less frequent.
    private static final long HEALTH_POLL_INTERVAL_MS  = 20_000L;
    private static final long HEALTH_RETRY_INTERVAL_MS = 5_000L;
    private static final long ENSURE_DECODER_INTERVAL_MS = 1_000L;

    private static final String STATE_IDLE         = "IDLE";
    private static final String STATE_STREAMING    = "STREAMING";
    private static final String STATE_DISCONNECTED = "DISCONNECTED";
    private static final String STATE_CONNECTING   = "CONNECTING";
    private static final String STATE_STARTING     = "STARTING";
    private static final String STATE_RECONNECTING = "RECONNECTING";

    private boolean daemonReachable = false;
    private String  daemonState     = STATE_IDLE;
    private String  loggedStatus    = "";

    private boolean statusPollInFlight = false;
    /** Incremented when the app switches sessions; results of older polls are dropped. */
    private int     sessionGeneration = 0;
    private OfflineDecider offlineDecider = new OfflineDecider();
    private long    lastEnsureDecoderAtMs = 0L;
    private long    nextHealthPollAtMs = 0L;
    private int     reconnectPollCount = 0;

    private final Handler         uiHandler;
    private final ExecutorService ioExecutor;
    private final TimeProvider    lastPictureAtMsProvider;
    private final Callbacks       callbacks;

    private final Runnable pollTask = new Runnable() {
        @Override
        public void run() {
            pollAsync();
            uiHandler.postDelayed(this, delayMs(daemonReachable, offlineDecider.isFailing(),
                    daemonState, countConnectingPolls()));
        }
    };

    public interface TimeProvider {
        /** Elapsed-realtime milliseconds, 0 when it never happened. */
        long getMs();
    }

    /** All of them are called on the UI thread. */
    public interface Callbacks {
        /**
         * @param status the answer of /status
         * @param health the answer of /health, null when this poll did not ask for it
         */
        void onDaemonStatus(JSONObject status, JSONObject health);

        /** Called for each failed poll once the daemon counts as unreachable. */
        void onDaemonOffline(boolean wasReachableBeforeThisPoll, Exception e);

        /** The computer is streaming, so the decoder has to run. */
        void ensureDecoderRunning();
    }

    public StatusPoller(
            Handler uiHandler,
            ExecutorService ioExecutor,
            TimeProvider lastPictureAtMsProvider,
            Callbacks callbacks
    ) {
        this.uiHandler  = uiHandler;
        this.ioExecutor = ioExecutor;
        this.lastPictureAtMsProvider = lastPictureAtMsProvider;
        this.callbacks  = callbacks;
    }

    /** Polls at once, then again and again until {@link #stop()}. */
    public void start() {
        uiHandler.removeCallbacks(pollTask);
        uiHandler.post(pollTask);
    }

    public void stop() {
        uiHandler.removeCallbacks(pollTask);
    }

    /** Forgets everything known about the previous session. Call on the UI thread, then start(). */
    public void resetSession() {
        sessionGeneration++;
        statusPollInFlight = false;
        offlineDecider = new OfflineDecider();
        daemonReachable = false;
        daemonState = STATE_IDLE;
        loggedStatus = "";
        nextHealthPollAtMs = 0L;
        reconnectPollCount = 0;
    }

    private void pollAsync() {
        if (statusPollInFlight) {
            return;
        }
        statusPollInFlight = true;
        int generation = sessionGeneration;
        boolean fetchHealth = !daemonReachable || SystemClock.elapsedRealtime() >= nextHealthPollAtMs;

        ioExecutor.execute(() -> {
            try {
                JSONObject status = HostApiClient.getStatus();
                // Only /status decides whether the computer is there.
                JSONObject health = fetchHealth ? fetchHealth() : null;
                postResult(generation, () -> {
                    if (fetchHealth) {
                        nextHealthPollAtMs = SystemClock.elapsedRealtime()
                                + (health != null ? HEALTH_POLL_INTERVAL_MS : HEALTH_RETRY_INTERVAL_MS);
                    }
                    processStatusResult(status, health);
                });
            } catch (Exception e) {
                postResult(generation, () -> processStatusFailure(e));
            }
        });
    }

    private void postResult(int generation, Runnable process) {
        uiHandler.post(() -> {
            if (generation == sessionGeneration) {
                statusPollInFlight = false;
                process.run();
            }
        });
    }

    private static JSONObject fetchHealth() {
        try {
            return HostApiClient.getHealth();
        } catch (Exception e) {
            Log.w(TAG, "/health failed, keeping the session: " + e);
            return null;
        }
    }

    private void processStatusResult(JSONObject status, JSONObject health) {
        daemonReachable = true;
        offlineDecider.onStatusReceived();
        daemonState = status.optString("state", STATE_IDLE).toUpperCase(Locale.US);

        String logged = "daemon state=" + daemonState + " run_id=" + status.optLong("run_id", 0L)
                + " last_error=" + status.optString("last_error", "");
        if (!logged.equals(loggedStatus)) {
            loggedStatus = logged;
            Log.i(TAG, logged);
        }

        callbacks.onDaemonStatus(status, health);

        if (STATE_STREAMING.equals(daemonState)) {
            long nowMs = SystemClock.elapsedRealtime();
            if (nowMs - lastEnsureDecoderAtMs >= ENSURE_DECODER_INTERVAL_MS) {
                lastEnsureDecoderAtMs = nowMs;
                callbacks.ensureDecoderRunning();
            }
        }
    }

    private void processStatusFailure(Exception e) {
        long lastPictureAtMs = lastPictureAtMsProvider.getMs();
        long pictureSilenceMs = lastPictureAtMs <= 0L
                ? Long.MAX_VALUE
                : SystemClock.elapsedRealtime() - lastPictureAtMs;
        if (!offlineDecider.onStatusFailed(daemonReachable, pictureSilenceMs)) {
            Log.w(TAG, "status poll failed, not offline yet: " + e);
            return;
        }
        boolean wasReachable = daemonReachable;
        daemonReachable = false;
        daemonState     = STATE_DISCONNECTED;
        nextHealthPollAtMs = 0L;
        // Once, not again every second while the computer stays away.
        if (!STATE_DISCONNECTED.equals(loggedStatus)) {
            loggedStatus = STATE_DISCONNECTED;
            Log.w(TAG, "daemon poll failed api=" + HostApiClient.API_BASE + ": " + e);
        }
        callbacks.onDaemonOffline(wasReachable, e);
    }

    /** How many polls in a row have seen a session that is on its way, this one not counted. */
    private int countConnectingPolls() {
        int before = reconnectPollCount;
        reconnectPollCount = isConnecting(daemonState) ? before + 1 : 0;
        return before;
    }

    private static boolean isConnecting(String state) {
        return STATE_CONNECTING.equals(state)
                || STATE_STARTING.equals(state)
                || STATE_RECONNECTING.equals(state);
    }

    static long delayMs(boolean reachable, boolean failing, String state, int connectingPolls) {
        if (!reachable) {
            return STATUS_POLL_OFFLINE_MS;
        }
        if (failing) {
            return STATUS_POLL_FAILING_MS;
        }
        if (isConnecting(state)) {
            // Exponential backoff: 200 → 400 → 800 → 1600 → 2000 (capped)
            return Math.min(
                    STATUS_POLL_RECONNECT_MS << Math.min(connectingPolls, 4),
                    STATUS_POLL_RECONNECT_MAX_MS);
        }
        return STATE_STREAMING.equals(state) ? STATUS_POLL_STREAMING_MS : STATUS_POLL_IDLE_MS;
    }
}
