package com.wbeam.telemetry;

import android.util.Log;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.atomic.AtomicBoolean;

/** Posts the player's metrics, one per second, to POST /v1/client-metrics. */
public final class ClientMetricsReporter {
    private static final String TAG = "WBeamMetrics";

    private final ExecutorService ioExecutor;
    private final AtomicBoolean postInFlight = new AtomicBoolean();

    public ClientMetricsReporter(ExecutorService ioExecutor) {
        this.ioExecutor = ioExecutor;
    }

    /** Safe to call from any thread. A sample is dropped while the one before is still on its way. */
    public void push(ClientMetricsSample metrics) {
        if (!postInFlight.compareAndSet(false, true)) {
            return;
        }
        try {
            SessionIdentity source = HostApiClient.getSessionIdentity();
            ioExecutor.execute(() -> post(source, metrics));
        } catch (RejectedExecutionException shuttingDown) {
            postInFlight.set(false);
        }
    }

    private void post(SessionIdentity source, ClientMetricsSample metrics) {
        try {
            HostApiClient.postClientMetrics(source, metrics.toJson());
        } catch (Exception e) {
            Log.w(TAG, "client-metrics post failed: " + e);
        } finally {
            postInFlight.set(false);
        }
    }
}
