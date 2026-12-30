package com.wbeam.stream;

import android.util.Log;
import android.view.Surface;
import android.view.SurfaceView;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.AuxSink;
import com.wbeam.api.StatusListener;
import com.wbeam.input.MessageSender;

/**
 * Owns the player of the live view. Call on the UI thread; the player's reports come back on it,
 * except audio.
 */
public final class MainStreamCoordinator {
    private static final String TAG = "WBeamStream";

    public interface Listener extends AuxSink {
        void onPlayerStatus(String state, String info);

        /** Called while the player that measured this sample is still active. */
        void onPlayerMetrics(ClientMetricsSample sample);
    }

    private final SurfaceView previewSurface;
    private final VideoFrameFitter frameFitter;
    private final Listener listener;
    private H264TcpPlayer player;
    private int viewWidth;
    private int viewHeight;

    public MainStreamCoordinator(SurfaceView previewSurface, Listener listener) {
        this.previewSurface = previewSurface;
        this.frameFitter = new VideoFrameFitter(previewSurface, this::setViewSize);
        this.listener = listener;
    }

    public void ensureDecoderRunning(Surface surface) {
        if (surface == null || !surface.isValid() || (player != null && player.isRunning())) {
            return;
        }
        Log.i(TAG, "start live view in " + previewSurface.getWidth() + "x" + previewSurface.getHeight());
        // The layout sizes the surface: VideoFrameFitter gives it the shape of the video.
        previewSurface.getHolder().setSizeFromLayout();
        PlayerReports reports = new PlayerReports();
        H264TcpPlayer next = new H264TcpPlayer(surface, reports);
        reports.player = next;
        player = next;
        next.setViewSize(viewWidth, viewHeight);
        next.start();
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
            player.stop();
            player = null;
        } else {
            player.onNewRun();
        }
    }

    /** The screen's safe area changed; {@code cornerRadii} as for {@link VideoFrameFitter}. */
    public void onSafeAreaChanged(int[] cornerRadii) {
        frameFitter.onSafeAreaChanged(cornerRadii);
    }

    /** The computer is told about each change of the pixels that the picture can fill. */
    private void setViewSize(int width, int height) {
        viewWidth = width;
        viewHeight = height;
        if (player != null) {
            player.setViewSize(width, height);
        }
    }

    /** Takes what is done on the picture; null when it does not go to the computer. */
    public MessageSender inputSender() {
        return player == null ? null : player.inputSender();
    }

    /** Takes this device's clipboard; null when the computer does not share it. */
    public MessageSender clipboardSender() {
        return player == null ? null : player.clipboardSender();
    }

    /** Elapsed-realtime of the newest frame shown on this device, 0 when there is none. */
    public long getLastPresentAtMs() {
        return player == null ? 0L : player.getLastPresentAtMs();
    }

    public void stopLiveView() {
        // Without a player nothing changes, and what was said last stays in the details.
        if (player == null) {
            return;
        }
        player.stop();
        player = null;
        listener.onPlayerStatus("idle", "");
    }

    private final class PlayerReports implements StatusListener {
        /** Set before the player starts. */
        private volatile H264TcpPlayer player;
        private String lastState;
        private String lastInfo;

        @Override
        public synchronized void onStatus(String state, String info) {
            if (state.equals(lastState) && info.equals(lastInfo)) {
                return;
            }
            lastState = state;
            lastInfo = info;
            postWhilePlaying(() -> listener.onPlayerStatus(state, info));
        }

        @Override
        public void onVideoSize(int width, int height) {
            postWhilePlaying(() -> frameFitter.onVideoSize(width, height));
        }

        @Override
        public void onClipboard(String text) {
            postWhilePlaying(() -> listener.onClipboard(text));
        }

        @Override
        public void onAudio(long timeMs, byte[] opusPacket) {
            listener.onAudio(timeMs, opusPacket);
        }

        @Override
        public void onClientMetrics(ClientMetricsSample metrics) {
            postWhilePlaying(() -> listener.onPlayerMetrics(metrics));
        }

        /** A report that reaches the UI thread after the player was stopped must not revive its state. */
        private void postWhilePlaying(Runnable report) {
            previewSurface.post(() -> {
                if (player.isRunning()) {
                    report.run();
                }
            });
        }
    }
}
