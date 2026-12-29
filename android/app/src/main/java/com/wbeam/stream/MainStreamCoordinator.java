package com.wbeam.stream;

import android.view.Surface;
import android.view.SurfaceView;

import com.wbeam.input.TouchSender;
import com.wbeam.ui.StreamConfigResolver;

public final class MainStreamCoordinator {
    @FunctionalInterface
    public interface ConfigProvider {
        StreamConfigResolver.Resolved get();
    }

    private final String tag;
    private final SurfaceView previewSurface;
    private final VideoFrameFitter frameFitter;
    private final VideoTestController videoTestController;
    private final ConfigProvider configProvider;
    private final LiveViewPlaybackCoordinator.StatusSink statusSink;
    private final LiveViewPlaybackCoordinator.StatsSink statsSink;
    private final LiveViewPlaybackCoordinator.MetricsSink metricsSink;
    private final LiveViewPlaybackCoordinator.UiThreadRunner uiThreadRunner;
    private final LiveViewPlaybackCoordinator.UiAction onStarted;
    private final LiveViewPlaybackCoordinator.UiAction onAfterStop;
    private final String stateError;
    private final String stateIdle;
    private H264TcpPlayer player;

    @SuppressWarnings("java:S107")
    public MainStreamCoordinator(
            String tag,
            SurfaceView previewSurface,
            VideoTestController videoTestController,
            ConfigProvider configProvider,
            LiveViewPlaybackCoordinator.StatusSink statusSink,
            LiveViewPlaybackCoordinator.StatsSink statsSink,
            LiveViewPlaybackCoordinator.MetricsSink metricsSink,
            LiveViewPlaybackCoordinator.UiThreadRunner uiThreadRunner,
            LiveViewPlaybackCoordinator.UiAction onStarted,
            LiveViewPlaybackCoordinator.UiAction onAfterStop,
            String stateError,
            String stateIdle
    ) {
        this.tag = tag;
        this.previewSurface = previewSurface;
        this.frameFitter = new VideoFrameFitter(previewSurface);
        this.videoTestController = videoTestController;
        this.configProvider = configProvider;
        this.statusSink = statusSink;
        this.statsSink = statsSink;
        this.metricsSink = metricsSink;
        this.uiThreadRunner = uiThreadRunner;
        this.onStarted = onStarted;
        this.onAfterStop = onAfterStop;
        this.stateError = stateError;
        this.stateIdle = stateIdle;
    }

    public void ensureDecoderRunning(Surface surface) {
        if (surface == null || !surface.isValid()) {
            return;
        }
        if (player != null && player.isRunning()) {
            return;
        }
        startLiveView(surface);
    }

    /**
     * A new daemon run may use another codec or size: tries again after giving up on one, and
     * counts decoder failures anew.
     */
    public void onNewRun() {
        if (player == null) {
            return;
        }
        if (player.hasUnsupportedCodec()) {
            stopPlaybackOnly();
        } else {
            player.onNewRun();
        }
    }

    /** Takes the touches on the picture; null when they do not go to the computer. */
    public TouchSender touchSender() {
        return player == null ? null : player.touchSender();
    }

    /** Elapsed-realtime of the newest frame shown on this device, 0 when there is none. */
    public long getLastPresentAtMs() {
        return player == null ? 0L : player.getLastPresentAtMs();
    }

    public void startLiveView(Surface surface) {
        videoTestController.release();
        player = LiveViewPlaybackCoordinator.start(
                tag,
                surface,
                player,
                previewSurface,
                frameFitter,
                configProvider.get(),
                statusSink,
                statsSink,
                metricsSink,
                uiThreadRunner,
                onStarted,
                stateError
        );
    }

    public void stopLiveView() {
        player = LiveViewPlaybackCoordinator.stop(
                player,
                () -> {
                    videoTestController.release();
                    onAfterStop.run();
                },
                statsSink,
                statusSink,
                stateIdle
        );
    }

    public void stopPlaybackOnly() {
        if (player != null) {
            player.stop();
            player = null;
        }
    }
}
