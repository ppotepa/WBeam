package com.wbeam.stream;

import android.media.MediaCodec;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.AuxSink;
import com.wbeam.api.StatusListener;

import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Reads the frames of one connection into a decoder. A {@link DecoderOutput} shows the pictures on
 * its own thread, while this one may wait for the next frame or for a free input buffer.
 */
@SuppressWarnings("java:S6541")
final class FramedVideoDecodeLoop {
    /** How often a quiet connection is left to look for a stall or a failed decoder. */
    private static final int HEADER_READ_TIMEOUT_MS = 200;
    private static final int PAYLOAD_READ_TIMEOUT_MS = 5_000;
    /** More frames than these inside the decoder count as none more. */
    private static final int DECODE_QUEUE_MAX_FRAMES = 2;

    private static final int RESYNC_SCAN_LIMIT = 64 * 1024;
    private static final int PAYLOAD_HARD_CAP = 32 * 1024 * 1024;

    interface RuntimeState {
        boolean isRunning();
        long getDroppedTotal();
        void addDroppedTotal(long delta);
        long getTooLateTotal();
        void addTooLateTotal(long delta);
        long getSessionConnectId();
        long nextSampleSeq();
        void resetReconnectDelayMs();
        void onFramePresented(long nowMs, long seq);
    }

    /** What the HELLO said about the video. */
    static final class Video {
        final boolean hevc;
        final boolean ultra;
        final int width;
        final int height;
        final int fps;

        Video(boolean hevc, boolean ultra, int width, int height, int fps) {
            this.hevc = hevc;
            this.ultra = ultra;
            this.width = width;
            this.height = height;
            this.fps = fps;
        }
    }

    private final String tag;
    private final Surface surface;
    private final StatusListener statusListener;
    /** Takes what comes next to the picture. */
    private final AuxSink aux;
    private final RuntimeState runtimeState;
    private final Video video;
    private final long frameUs;
    private final NoPresentWatchdog watchdog;
    private final String stateConnecting;
    private final String stateStreaming;

    // Reusable scratch buffers — avoid per-frame allocations and GC pressure.
    private final byte[] streamReadScratch = new byte[16 * 1024];
    private final long[] decodeNsBuf = new long[128];
    private final long[] decodeNsScratch = new long[128];

    /** Frames queued that have not come out again; a decoder need not give back every one. */
    private final AtomicInteger inDecoder = new AtomicInteger();
    private final AtomicInteger submittedFrames = new AtomicInteger();
    private final VideoFrameCounters frames =
            new VideoFrameCounters(Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE);
    private final AtomicInteger skippedFrames = new AtomicInteger();
    private final PresentationMetrics presentation = new PresentationMetrics();

    @SuppressWarnings("java:S107")
    FramedVideoDecodeLoop(
            String tag,
            Surface surface,
            StatusListener statusListener,
            AuxSink aux,
            RuntimeState runtimeState,
            Video video,
            NoPresentWatchdog watchdog,
            String stateConnecting,
            String stateStreaming
    ) {
        this.tag = tag;
        this.surface = surface;
        this.statusListener = statusListener;
        this.aux = aux;
        this.runtimeState = runtimeState;
        this.video = video;
        this.frameUs = 1_000_000L / video.fps;
        this.watchdog = watchdog;
        this.stateConnecting = stateConnecting;
        this.stateStreaming = stateStreaming;
    }

    /** Returns when the player stops; a lost connection or a failed decoder ends it by throwing. */
    void run(InputStream input, Socket streamSocket, boolean lowLatency, byte[] payloadBuf)
            throws IOException, UnsupportedCodecException {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);

        final String mime = video.hevc ? "video/hevc" : "video/avc";
        if (!DecoderSupport.codecSupported(mime)) {
            throw new UnsupportedCodecException(video.hevc ? "H.265" : "H.264");
        }
        MediaCodec codec = DecoderSupport.open(mime, video.width, video.height, surface, lowLatency);
        DecoderOutput output = new DecoderOutput(outputOf(codec), new OutputReport());
        try {
            // Android 14 guarantees a callback for each frame rendered to the surface.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                try {
                    codec.setOnFrameRenderedListener((source, pts, time) -> frames.onSurfaceRendered(),
                            new Handler(Looper.getMainLooper()));
                } catch (IllegalStateException | UnsupportedOperationException failure) {
                    Log.w(tag, "Surface callbacks unavailable, present_fps will remain zero", failure);
                }
            }
            askForFrameRate();
            output.start();
            readFrames(input, streamSocket, codec, output, payloadBuf);
        } finally {
            output.close();
            release(codec);
        }
    }

    /** Lets a display with several refresh rates choose one that fits the video. */
    private void askForFrameRate() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                surface.setFrameRate(video.fps, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
            } catch (RuntimeException e) {
                Log.w(tag, "no frame rate for the display: " + e);
            }
        }
    }

    @SuppressWarnings({"java:S3776", "java:S135"})
    private void readFrames(
            InputStream input,
            Socket streamSocket,
            MediaCodec codec,
            DecoderOutput output,
            byte[] payloadBuf
    ) throws IOException {
        byte[] hdrBuf = new byte[WbtpProtocol.FRAME_HEADER_SIZE];
        long bytes = 0L;
        long droppedSec = 0L;
        int maxPayloadSeen = 0;
        long waitGateDrops = 0L;
        int decodeNsBufN = 0;
        long lastLog = SystemClock.elapsedRealtime();
        long expectedSeq = -1L;
        // Wait for the first IDR so we can extract and queue SPS/PPS as
        // explicit CODEC_CONFIG buffers before handing the decoder any
        // payload data.  Without this the decoder may show only the first
        // keyframe (wallpaper) and refuse to render subsequent P-frames.
        boolean waitForKeyframe = true;

        // After enough frames are decoded, the watchdog is scaled by the observed
        // P90 decode time so that slow devices (ARM v7, low-end SoCs) do not
        // trigger false flush/reconnect cycles during normal decode.
        // Update every 64 queued frames to amortise the percentile cost.
        final long frameBudgetMs = Math.max(1L, frameUs / 1_000L);
        final int seqGapBudget = StreamBufferMath.computeSeqGapBudget(frameUs, video.ultra);
        final DecoderInputWait inputWait = new DecoderInputWait(timeoutUs -> {
            output.throwIfFailed();
            return codec.dequeueInputBuffer(timeoutUs);
        }, SystemClock::elapsedRealtime, runtimeState::isRunning);

        while (runtimeState.isRunning()) {
            output.throwIfFailed();
            long checkMs = SystemClock.elapsedRealtime();
            NoPresentWatchdog.Step stallStep = watchdog.check(checkMs);
            if (stallStep == NoPresentWatchdog.Step.RECONNECT) {
                String stall = "no picture for " + watchdog.waitedMs(checkMs)
                        + "ms after a frame arrived (" + watchdog.queuedFrames() + " queued)";
                // Without a flush the decoder may just have had too little to decode.
                throw watchdog.hasFlushed() ? new DecoderException(stall) : new IOException(stall);
            }
            if (stallStep == NoPresentWatchdog.Step.FLUSH) {
                Log.w(tag, "no picture for " + watchdog.waitedMs(checkMs) + "ms, "
                        + watchdog.queuedFrames() + " frames queued: flushing decoder");
                try {
                    output.flush(codec::flush);
                } catch (RuntimeException flushErr) {
                    throw new DecoderException("decoder flush failed", flushErr);
                }
                watchdog.onFlushed(checkMs);
                inDecoder.set(0);
                waitForKeyframe = true;
                statusListener.onStatus(stateConnecting, "");
            }

            try {
                streamSocket.setSoTimeout(HEADER_READ_TIMEOUT_MS);
                WbtpFrameIo.awaitByte(input);
            } catch (SocketTimeoutException quiet) {
                continue;
            }
            streamSocket.setSoTimeout(PAYLOAD_READ_TIMEOUT_MS);
            WbtpProtocol.FrameHeader frameHeader =
                    WbtpProtocol.readFrameHeader(input, hdrBuf, RESYNC_SCAN_LIMIT);
            boolean frameIsKey = frameHeader.frameIsKey;
            long seqU32 = frameHeader.seqU32;
            int payloadLen = frameHeader.payloadLen;
            WbtpPayloadBuffer.validatePayloadLength(payloadLen, PAYLOAD_HARD_CAP);
            if (frameHeader.aux) {
                // No picture: it has no number and counts as nothing.
                WbtpProtocol.readAux(input, payloadLen, aux);
                continue;
            }
            maxPayloadSeen = Math.max(maxPayloadSeen, payloadLen);

            if (expectedSeq < 0) {
                expectedSeq = seqU32;
            }
            if (seqU32 < expectedSeq) {
                WbtpFrameIo.skipFully(input, streamReadScratch, payloadLen);
                frames.onReceived();
                bytes += WbtpProtocol.FRAME_HEADER_SIZE + payloadLen;
                droppedSec++;
                continue;
            }
            if (seqU32 > expectedSeq + seqGapBudget) {
                expectedSeq = seqU32;
            }
            // Comes out of the decoder with the picture and so says which frame was shown.
            long ptsUs = seqU32 * frameUs;
            bytes += WbtpProtocol.FRAME_HEADER_SIZE + payloadLen;

            if (!frameIsKey && !waitForKeyframe) {
                int inputIndex = inputWait.await();
                if (inputIndex == DecoderInputWait.STOPPED) {
                    break;
                }
                long t0 = SystemClock.elapsedRealtimeNanos();
                if (!MediaCodecBridge.queueNalFromStream(
                        codec, inputIndex, input, streamReadScratch, payloadLen, ptsUs)) {
                    // Going on without it would smear; a new connection starts with a full picture.
                    throw new DecoderException("decoder cannot take a frame of " + payloadLen + " bytes");
                }
                decodeNsBuf[(decodeNsBufN++) & 127] = SystemClock.elapsedRealtimeNanos() - t0;
                frames.onReceived();
                onQueued();
                expectedSeq = seqU32 + 1;
            } else {
                payloadBuf = WbtpPayloadBuffer.ensureCapacity(payloadBuf, payloadLen, PAYLOAD_HARD_CAP,
                        tag, "WBTP payload buffer grow seq=" + seqU32 + " payload=" + payloadLen + " ");
                WbtpFrameIo.readFully(input, payloadBuf, payloadLen);
                frames.onReceived();

                boolean isRecovery = frameIsKey || StreamNalUtils.containsRecoveryNal(
                        payloadBuf, payloadLen, video.hevc, RESYNC_SCAN_LIMIT);
                if (waitForKeyframe && isRecovery) {
                    waitForKeyframe = false;
                    Log.w(tag, "recovery-unlock: seq=" + seqU32 + " key=" + frameIsKey
                            + " payload=" + payloadLen);
                    if (!video.hevc) {
                        StreamNalUtils.AvcCsd csd = StreamNalUtils.extractAvcCsd(payloadBuf, payloadLen);
                        boolean spsOk = csd.sps == null || queueConfig(inputWait, codec, csd.sps);
                        boolean ppsOk = csd.pps == null || queueConfig(inputWait, codec, csd.pps);
                        if (!spsOk || !ppsOk) {
                            Log.w(tag, "recovery AVC: codec-config enqueue failed sps=" + spsOk
                                    + " pps=" + ppsOk + " seq=" + seqU32 + "; waiting for next keyframe");
                            waitForKeyframe = true;
                        }
                    }
                }
                if (!waitForKeyframe) {
                    int inputIndex = inputWait.await();
                    if (inputIndex == DecoderInputWait.STOPPED) {
                        break;
                    }
                    long t0 = SystemClock.elapsedRealtimeNanos();
                    if (MediaCodecBridge.queueNal(codec, inputIndex, payloadBuf, payloadLen, ptsUs)) {
                        decodeNsBuf[(decodeNsBufN++) & 127] = SystemClock.elapsedRealtimeNanos() - t0;
                        onQueued();
                    } else {
                        // The frames after this one refer to it.
                        Log.w(tag, "decoder cannot take a frame; waiting for a full one seq=" + seqU32);
                        waitForKeyframe = true;
                        watchdog.onFrameUnusable(SystemClock.elapsedRealtime());
                        droppedSec++;
                    }
                } else {
                    droppedSec++;
                    watchdog.onFrameUnusable(SystemClock.elapsedRealtime());
                    if (!isRecovery && (++waitGateDrops & 31) == 1) {
                        Log.w(tag, "waitForKeyframe drop: seq=" + seqU32
                                + " payload=" + payloadLen + " dropped=" + waitGateDrops);
                    }
                }
                expectedSeq = seqU32 + 1;
            }

            long nowMs = SystemClock.elapsedRealtime();

            // Update the scale every 64 queued frames.
            if (watchdog.scaleUpdateDue(decodeNsBufN)) {
                double p90Ms = StreamBufferMath.percentileMs(
                        decodeNsBuf, Math.min(decodeNsBufN, 128), 0.90, decodeNsScratch);
                // Capped at 3x to prevent runaway.
                watchdog.setScale(p90Ms > frameBudgetMs * 1.5
                        ? Math.min(3.0, p90Ms / Math.max(1.0, frameBudgetMs))
                        : 1.0);
            }

            if (nowMs - lastLog >= 1000) {
                int skipped = skippedFrames.getAndSet(0);
                frames.onOutput(submittedFrames.getAndSet(0), skipped);
                VideoFrameCounters.Window window = frames.takeWindow();
                runtimeState.addDroppedTotal(droppedSec);
                // Only the ultra mode counts pictures that a newer one replaced as late.
                runtimeState.addTooLateTotal(video.ultra ? skipped : 0);
                reportState();
                double sampleSeconds = Math.max(0.001, (nowMs - lastLog) / 1000.0);
                int samples = Math.min(decodeNsBufN, 128);
                statusListener.onClientMetrics(new ClientMetricsSample(
                        window.received / sampleSeconds,
                        window.decoded / sampleSeconds,
                        window.presented / sampleSeconds,
                        (long) (bytes / sampleSeconds),
                        StreamBufferMath.percentileMs(decodeNsBuf, samples, 0.50, decodeNsScratch),
                        StreamBufferMath.percentileMs(decodeNsBuf, samples, 0.95, decodeNsScratch),
                        presentation.renderP95Ms(),
                        presentation.frameTimeP95Ms(),
                        StreamBufferMath.estimateTransportDepthFrames(Math.max(0, input.available()),
                                Math.max(512, maxPayloadSeen + WbtpProtocol.FRAME_HEADER_SIZE)),
                        // The frame just queued is no backlog.
                        Math.min(DECODE_QUEUE_MAX_FRAMES, Math.max(0, inDecoder.get() - 1)),
                        0, // pictures go to the surface at once, none waits to be rendered
                        0,
                        runtimeState.getDroppedTotal(),
                        runtimeState.getTooLateTotal(),
                        (runtimeState.getSessionConnectId() << 32) | (runtimeState.nextSampleSeq() & 0xFFFFFFFFL)
                ));
                bytes = 0;
                droppedSec = 0;
                maxPayloadSeen = 0;
                decodeNsBufN = 0;
                presentation.clearWindow();
                lastLog = nowMs;
            }
        }
    }

    private void onQueued() {
        watchdog.onFrameQueued(SystemClock.elapsedRealtime());
        inDecoder.incrementAndGet();
    }

    /** Both threads report under the watchdog's lock, so the older news cannot arrive last. */
    private void reportState() {
        synchronized (watchdog) {
            if (watchdog.isShowing()) {
                runtimeState.resetReconnectDelayMs();
                statusListener.onStatus(stateStreaming, "");
            } else {
                statusListener.onStatus(stateConnecting, "");
            }
        }
    }

    /** Called on the output thread for each picture that leaves the decoder. */
    private void onPictureOut() {
        if (inDecoder.get() > 0) {
            inDecoder.decrementAndGet();
        }
    }

    private final class OutputReport implements DecoderOutput.Listener {
        @Override
        public void onSkipped() {
            onPictureOut();
            skippedFrames.incrementAndGet();
        }

        @Override
        public void onShown(long ptsUs, long releaseStartNs, long releaseEndNs) {
            onPictureOut();
            submittedFrames.incrementAndGet();
            presentation.record(releaseStartNs, releaseEndNs);
            synchronized (watchdog) {
                runtimeState.onFramePresented(SystemClock.elapsedRealtime(), ptsUs / frameUs);
                if (watchdog.onFramePresented()) {
                    statusListener.onStatus(stateStreaming, "");
                }
            }
        }
    }

    private static DecoderOutput.Codec outputOf(MediaCodec codec) {
        return new DecoderOutput.Codec() {
            private final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();

            @Override
            public int dequeue(long timeoutUs) {
                return codec.dequeueOutputBuffer(info, timeoutUs);
            }

            @Override
            public boolean isPicture() {
                return (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0;
            }

            @Override
            public long ptsUs() {
                return info.presentationTimeUs;
            }

            @Override
            public void release(int index, boolean show) {
                if (show) {
                    // "Now" as the time: a picture still waiting for the display is replaced by this one.
                    codec.releaseOutputBuffer(index, System.nanoTime());
                } else {
                    codec.releaseOutputBuffer(index, false);
                }
            }
        };
    }

    private void release(MediaCodec codec) {
        try {
            codec.stop();
        } catch (IllegalStateException ignored) {
            // Expected when the decoder failed
        }
        codec.release();
    }

    private static boolean queueConfig(DecoderInputWait inputWait, MediaCodec codec, byte[] data)
            throws IOException {
        int inputIndex = inputWait.await();
        return inputIndex != DecoderInputWait.STOPPED
                && MediaCodecBridge.queueCodecConfig(codec, inputIndex, data);
    }
}
