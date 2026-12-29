package com.wbeam.stream;

import android.graphics.Rect;
import android.util.Log;
import android.view.Surface;
import android.view.SurfaceView;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.StatusListener;
import com.wbeam.ui.StreamConfigResolver;

import java.util.Locale;

public final class LiveViewPlaybackCoordinator {
    @FunctionalInterface
    public interface StatusSink {
        void onStatus(String state, String info, long bps);
    }

    @FunctionalInterface
    public interface StatsSink {
        void onStats(String line);
    }

    @FunctionalInterface
    public interface MetricsSink {
        void onMetrics(ClientMetricsSample metrics);
    }

    @FunctionalInterface
    public interface UiThreadRunner {
        void post(Runnable action);
    }

    @FunctionalInterface
    public interface UiAction {
        void run();
    }

    private LiveViewPlaybackCoordinator() {
    }

    @SuppressWarnings("java:S107")
    public static H264TcpPlayer start(
            String tag,
            Surface surface,
            H264TcpPlayer currentPlayer,
            SurfaceView preview,
            VideoFrameFitter frameFitter,
            StreamConfigResolver.Resolved cfg,
            StatusSink statusSink,
            StatsSink statsSink,
            MetricsSink metricsSink,
            UiThreadRunner uiThreadRunner,
            UiAction onStarted,
            String stateError
    ) {
        if (surface == null || !surface.isValid()) {
            statusSink.onStatus(stateError, "surface not ready yet", 0);
            return currentPlayer;
        }
        if (currentPlayer != null && currentPlayer.isRunning()) {
            return currentPlayer;
        }

        long frameUs = Math.max(1L, 1_000_000L / Math.max(1, cfg.fps));
        logStartLiveViewConfig(tag, cfg, preview, surface);
        // The layout sizes the surface: VideoFrameFitter gives it the shape of the video.
        preview.getHolder().setSizeFromLayout();
        logSurfaceFrame(tag, preview);

        PlayerStatusListener listener =
                new PlayerStatusListener(uiThreadRunner, frameFitter, statusSink, statsSink, metricsSink);
        H264TcpPlayer player = new H264TcpPlayer(
                surface,
                listener,
                cfg.width,
                cfg.height,
                frameUs
        );
        listener.player = player;
        player.start();
        onStarted.run();
        return player;
    }

    public static H264TcpPlayer stop(
            H264TcpPlayer currentPlayer,
            UiAction onAfterStop,
            StatsSink statsSink,
            StatusSink statusSink,
            String stateIdle
    ) {
        if (currentPlayer != null) {
            currentPlayer.stop();
        }
        onAfterStop.run();
        statsSink.onStats("fps in/out: - | drops: - | late: - | q(t/d/r): -/-/- | reconnects: -");
        statusSink.onStatus(stateIdle, "stopped", 0);
        return null;
    }

    private static final class PlayerStatusListener implements StatusListener {
        private final UiThreadRunner uiThreadRunner;
        private final VideoFrameFitter frameFitter;
        private final StatusSink statusSink;
        private final StatsSink statsSink;
        private final MetricsSink metricsSink;
        /** Set before the player starts. */
        private volatile H264TcpPlayer player;
        private String lastStatusState;
        private String lastStatusInfo;
        private long lastStatusBps = Long.MIN_VALUE;
        private String lastStatsLine;

        PlayerStatusListener(
                UiThreadRunner uiThreadRunner,
                VideoFrameFitter frameFitter,
                StatusSink statusSink,
                StatsSink statsSink,
                MetricsSink metricsSink
        ) {
            this.uiThreadRunner = uiThreadRunner;
            this.frameFitter = frameFitter;
            this.statusSink = statusSink;
            this.statsSink = statsSink;
            this.metricsSink = metricsSink;
        }

        @Override
        public void onStatus(String state, String info, long bps) {
            if (bps == lastStatusBps
                    && equalsNullable(state, lastStatusState)
                    && equalsNullable(info, lastStatusInfo)) {
                return;
            }
            lastStatusState = state;
            lastStatusInfo = info;
            lastStatusBps = bps;
            postWhilePlaying(() -> statusSink.onStatus(state, info, bps));
        }

        @Override
        public void onVideoSize(int width, int height) {
            postWhilePlaying(() -> frameFitter.onVideoSize(width, height));
        }

        @Override
        public void onStats(String line) {
            if (equalsNullable(line, lastStatsLine)) {
                return;
            }
            lastStatsLine = line;
            postWhilePlaying(() -> statsSink.onStats(line));
        }

        @Override
        public void onClientMetrics(ClientMetricsSample metrics) {
            metricsSink.onMetrics(metrics);
        }

        /** A report that reaches the UI thread after the player was stopped must not revive its state. */
        private void postWhilePlaying(Runnable report) {
            uiThreadRunner.post(() -> {
                if (player.isRunning()) {
                    report.run();
                }
            });
        }
    }

    private static boolean equalsNullable(String left, String right) {
        return left == null ? right == null : left.equals(right);
    }

    private static void logStartLiveViewConfig(
            String tag,
            StreamConfigResolver.Resolved cfg,
            SurfaceView preview,
            Surface surface
    ) {
        Log.i(tag, String.format(
                Locale.US,
                "startLiveView: cfg=%dx%d@%dfps view=%dx%d surfaceValid=%s",
                cfg.width,
                cfg.height,
                cfg.fps,
                preview.getWidth(),
                preview.getHeight(),
                surface != null && surface.isValid()
        ));
    }

    private static void logSurfaceFrame(String tag, SurfaceView preview) {
        try {
            Rect frame = preview.getHolder().getSurfaceFrame();
            if (frame != null) {
                Log.i(tag, String.format(
                        Locale.US,
                        "startLiveView: surfaceFrame=%dx%d",
                        frame.width(),
                        frame.height()
                ));
            }
        } catch (Exception ignored) {
            // surface frame logging is best-effort
        }
    }
}
