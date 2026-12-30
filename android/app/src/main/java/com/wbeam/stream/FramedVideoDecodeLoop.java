package com.wbeam.stream;

import android.media.MediaCodec;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.StatusListener;

import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.util.Locale;

@SuppressWarnings("java:S6541")
final class FramedVideoDecodeLoop {
    private static final long DRAIN_IDLE_CHECK_MS = 50L;
    private static final int HEADER_READ_TIMEOUT_MS = 50;
    private static final int PAYLOAD_READ_TIMEOUT_MS = 5_000;

    private static final String SEP_SPS = " sps=";
    private static final String SEP_PPS = " pps=";
    private static final String SEP_SEQ = " seq=";
    private static final String SEP_PAYLOAD = " payload=";
    private static final String SEP_QDECODE = " qDecode=";
    private static final String STATUS_SHOWING = "showing the picture";

    interface RuntimeState {
        boolean isRunning();
        long getDroppedTotal();
        void addDroppedTotal(long delta);
        long getTooLateTotal();
        void addTooLateTotal(long delta);
        long getReconnects();
        long getSessionConnectId();
        long nextSampleSeq();
        void resetReconnectDelayMs();
        void onFramePresented(long nowMs);
    }

    private final String tag;
    private final Surface surface;
    private final StatusListener statusListener;
    private final RuntimeState runtimeState;
    private final long frameUs;
    private final int decodeWidth;
    private final int decodeHeight;
    private final int helloCodecHevc;
    private final int helloCodecPng;
    private final int helloModeMask;
    private final int helloModeUltra;
    private final int helloModeQuality;
    private final int decodeQueueMaxFrames;
    private final int renderQueueMaxFrames;
    private final int frameHeaderSize;
    private final int frameMagic;
    private final int frameResyncScanLimit;
    private final int frameFlagKeyframe;
    private final int framePayloadInitialCap;
    private final int framePayloadHardCap;
    private final NoPresentWatchdog watchdog;
    private final String stateConnecting;
    private final String stateStreaming;

    // Reusable scratch buffers — avoid per-frame allocations and GC pressure.
    private final byte[] streamReadScratch = new byte[16 * 1024];
    private final long[] decodeNsBuf = new long[128];
    private final long[] decodeNsScratch = new long[128];

    @SuppressWarnings("java:S107")
    FramedVideoDecodeLoop(
            String tag,
            Surface surface,
            StatusListener statusListener,
            RuntimeState runtimeState,
            long frameUs,
            int decodeWidth,
            int decodeHeight,
            int helloCodecHevc,
            int helloCodecPng,
            int helloModeMask,
            int helloModeUltra,
            int helloModeQuality,
            int decodeQueueMaxFrames,
            int renderQueueMaxFrames,
            int frameHeaderSize,
            int frameMagic,
            int frameResyncScanLimit,
            int frameFlagKeyframe,
            int framePayloadInitialCap,
            int framePayloadHardCap,
            NoPresentWatchdog watchdog,
            String stateConnecting,
            String stateStreaming
    ) {
        this.tag = tag;
        this.surface = surface;
        this.statusListener = statusListener;
        this.runtimeState = runtimeState;
        this.frameUs = frameUs;
        this.decodeWidth = decodeWidth;
        this.decodeHeight = decodeHeight;
        this.helloCodecHevc = helloCodecHevc;
        this.helloCodecPng = helloCodecPng;
        this.helloModeMask = helloModeMask;
        this.helloModeUltra = helloModeUltra;
        this.helloModeQuality = helloModeQuality;
        this.decodeQueueMaxFrames = decodeQueueMaxFrames;
        this.renderQueueMaxFrames = renderQueueMaxFrames;
        this.frameHeaderSize = frameHeaderSize;
        this.frameMagic = frameMagic;
        this.frameResyncScanLimit = frameResyncScanLimit;
        this.frameFlagKeyframe = frameFlagKeyframe;
        this.framePayloadInitialCap = framePayloadInitialCap;
        this.framePayloadHardCap = framePayloadHardCap;
        this.watchdog = watchdog;
        this.stateConnecting = stateConnecting;
        this.stateStreaming = stateStreaming;
    }

    @SuppressWarnings({
            "java:S3776",
            "java:S6541",
            "java:S3358",
            "java:S135",
            "java:S1854"
    })
    void run(
            InputStream input,
            Socket streamSocket,
            MediaCodec[] codecRef,
            int helloFlags,
            long streamSessionId,
            byte[] hdrBuf,
            byte[] payloadBuf
    ) throws IOException {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);

        long bytes = 0L;
        // Older codecs may omit render notifications for displayed frames.
        final boolean observeSurface = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE;
        final VideoFrameCounters frames = new VideoFrameCounters(observeSurface);
        long droppedSec = 0L;
        int maxPayloadSeen = 0;
        long payloadGrowEvents = 0L;
        long resyncSuccessSec = 0L;
        long flushCountSec = 0L;
        long recoveryUnlockSec = 0L;
        long waitGateDropsSec = 0L;
        int decodeNsBufN = 0;
        long lastLog = SystemClock.elapsedRealtime();
        long expectedSeq = -1L;
        ArrivalClock arrivalClock = new ArrivalClock();
        boolean waitForKeyframe = false;

        // After enough frames are decoded, the watchdog is scaled by the observed
        // P90 decode time so that slow devices (ARM v7, low-end SoCs) do not
        // trigger false flush/reconnect cycles during normal decode.
        // Update every 64 queued frames to amortise the percentile cost.
        final long frameBudgetMs = Math.max(1L, frameUs / 1_000L);

        final boolean isPng = (helloFlags & helloCodecPng) != 0;
        final boolean isHevc = !isPng && (helloFlags & helloCodecHevc) != 0;
        final int streamMode = helloFlags & helloModeMask;
        final boolean isUltraMode = streamMode == helloModeUltra;
        final String videoMime;
        if (isPng) {
            videoMime = "image/png";
        } else if (isHevc) {
            videoMime = "video/hevc";
        } else {
            videoMime = "video/avc";
        }
        final String modeLabel;
        if (streamMode == helloModeUltra) {
            modeLabel = "ultra";
        } else if (streamMode == helloModeQuality) {
            modeLabel = "quality";
        } else {
            modeLabel = "stable";
        }
        Log.i(tag, String.format(Locale.US, "WBTP hello session=0x%016x codec=%s mode=%s",
                streamSessionId, isPng ? "PNG" : (isHevc ? "HEVC" : "AVC"), modeLabel));

        if (isPng) {
            throw new IOException("WBTP PNG lane passed to video decode loop");
        }

        final int seqGapBudget = StreamBufferMath.computeSeqGapBudget(frameUs, isUltraMode);
        // Late output is dropped in ultra mode only; input never is.
        final Decoder decoder = new Decoder(isUltraMode, Math.max(120L, frameBudgetMs * 4L), frames);
        final DecoderInputWait inputWait =
                new DecoderInputWait(decoder, SystemClock::elapsedRealtime, runtimeState::isRunning);

        if (!DecoderSupport.codecSupported(videoMime)) {
            throw new UnsupportedCodecException(isHevc ? "H.265" : "H.264");
        }

        final boolean legacyAvcBootstrap = !isHevc
                && Build.VERSION.SDK_INT <= Build.VERSION_CODES.JELLY_BEAN_MR1;
        byte[] legacySps = null;
        byte[] legacyPps = null;

        MediaCodec codec = null;
        if (!legacyAvcBootstrap) {
            try {
                codec = MediaCodec.createDecoderByType(videoMime);
                codecRef[0] = codec; // released by the caller, also when the setup below fails
                MediaFormat fmt = MediaFormat.createVideoFormat(videoMime, decodeWidth, decodeHeight);
                codec.configure(fmt, surface, null, 0);
                codec.start();
                decoder.codec = codec;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    try {
                        codec.setOnFrameRenderedListener(
                                (source, pts, time) -> frames.onSurfaceRendered(),
                                new Handler(Looper.getMainLooper()));
                    } catch (IllegalStateException | UnsupportedOperationException failure) {
                        // Keep playing, but never substitute submissions for missing evidence.
                        Log.w(tag, "Surface callbacks unavailable, present_fps will remain zero", failure);
                    }
                }
            } catch (Exception e) {
                if (!DecoderSupport.sizeSupported(codec, videoMime, decodeWidth, decodeHeight)) {
                    throw new UnsupportedCodecException(decodeWidth + " × " + decodeHeight);
                }
                throw new DecoderException("decoder init failed for " + videoMime, e);
            }
            // Wait for the first IDR so we can extract and queue SPS/PPS as
            // explicit CODEC_CONFIG buffers before handing the decoder any
            // payload data.  Without this the decoder may show only the first
            // keyframe (wallpaper) and refuse to render subsequent P-frames.
            waitForKeyframe = true;
        } else {
            waitForKeyframe = true;
            Log.i(tag, "legacy AVC bootstrap enabled (API " + Build.VERSION.SDK_INT + ")");
        }

        while (runtimeState.isRunning()) {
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
                    codec.flush();
                } catch (Exception flushErr) {
                    throw new DecoderException("decoder flush failed", flushErr);
                }
                watchdog.onFlushed(checkMs);
                decoder.pending = 0;
                waitForKeyframe = true;
                flushCountSec++;
                statusListener.onStatus(stateConnecting, "decoder stalled: flushing", 0);
            }

            try {
                streamSocket.setSoTimeout(HEADER_READ_TIMEOUT_MS);
                WbtpFrameIo.awaitByte(input);
            } catch (SocketTimeoutException timeout) {
                if (codec != null) {
                    decoder.drainIfDue(SystemClock.elapsedRealtime());
                }
                continue;
            }
            streamSocket.setSoTimeout(PAYLOAD_READ_TIMEOUT_MS);
            WbtpProtocol.FrameHeader frameHeader = WbtpProtocol.readFrameHeader(
                    input,
                    hdrBuf,
                    frameHeaderSize,
                    frameMagic,
                    frameResyncScanLimit,
                    frameFlagKeyframe
            );
            if (frameHeader.resynced) {
                resyncSuccessSec++;
            }
            boolean frameIsKey = frameHeader.frameIsKey;
            long seqU32 = frameHeader.seqU32;
            long ptsUs = arrivalClock.next(System.nanoTime() / 1_000L);
            int payloadLen = frameHeader.payloadLen;

            WbtpPayloadBuffer.validatePayloadLength(payloadLen, framePayloadHardCap);
            maxPayloadSeen = Math.max(maxPayloadSeen, payloadLen);

            if (expectedSeq < 0) {
                expectedSeq = seqU32;
            }
            if (seqU32 < expectedSeq) {
                WbtpFrameIo.skipFully(input, streamReadScratch, payloadLen);
                frames.onReceived();
                bytes += frameHeaderSize + payloadLen;
                droppedSec++;
                continue;
            }
            if (seqU32 > expectedSeq + seqGapBudget) {
                expectedSeq = seqU32;
            }

            if (codec != null) {
                decoder.drainIfDue(SystemClock.elapsedRealtime());
            }

            boolean needsRecoveryScan = !frameIsKey && waitForKeyframe;
            boolean useBufferedPayload = frameIsKey
                    || needsRecoveryScan
                    || (legacyAvcBootstrap && codec == null);
            boolean isRecovery = frameIsKey;

            if (!useBufferedPayload && codec != null) {
                bytes += frameHeaderSize + payloadLen;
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
                decoder.onQueued();
                expectedSeq = seqU32 + 1;
            } else {
                byte[] grownPayloadBuf = WbtpPayloadBuffer.ensureCapacity(
                        payloadBuf,
                        payloadLen,
                        framePayloadHardCap,
                        tag,
                        "WBTP payload buffer grow "
                                + SEP_SEQ + seqU32 + SEP_PAYLOAD + payloadLen + " mode=" + modeLabel + " "
                );
                if (grownPayloadBuf != payloadBuf) {
                    payloadBuf = grownPayloadBuf;
                    payloadGrowEvents++;
                }

                WbtpFrameIo.readFully(input, payloadBuf, payloadLen);
                frames.onReceived();
                bytes += frameHeaderSize + payloadLen;

                if (legacyAvcBootstrap && codec == null) {
                    StreamNalUtils.AvcCsd avcCsd = StreamNalUtils.extractAvcCsd(payloadBuf, payloadLen);
                    if (avcCsd.sps != null) {
                        legacySps = avcCsd.sps;
                    }
                    if (avcCsd.pps != null) {
                        legacyPps = avcCsd.pps;
                    }
                    if (legacySps != null && legacyPps != null) {
                        try {
                            codec = MediaCodecBridge.createAvcDecoderWithCsd(
                                    legacySps,
                                    legacyPps,
                                    decodeWidth,
                                    decodeHeight,
                                    framePayloadInitialCap,
                                    surface
                            );
                            codecRef[0] = codec;
                            decoder.codec = codec;
                            boolean spsOk = queueConfig(inputWait, codec, legacySps);
                            boolean ppsOk = queueConfig(inputWait, codec, legacyPps);
                            if (!spsOk || !ppsOk) {
                                Log.w(tag, "legacy AVC: codec-config enqueue failed"
                                        + SEP_SPS + spsOk + SEP_PPS + ppsOk
                                        + "; will wait for next keyframe");
                            }
                            waitForKeyframe = true;
                            Log.i(tag, "legacy AVC decoder configured from in-stream SPS/PPS");
                        } catch (DecoderException e) {
                            throw e;
                        } catch (Exception e) {
                            throw new DecoderException("legacy AVC bootstrap failed", e);
                        }
                    } else {
                        watchdog.onFrameUnusable(SystemClock.elapsedRealtime());
                        droppedSec++;
                        expectedSeq = seqU32 + 1;
                    }
                } else if (codec == null) {
                    droppedSec++;
                    expectedSeq = seqU32 + 1;
                } else {
                    isRecovery = frameIsKey || (needsRecoveryScan && StreamNalUtils.containsRecoveryNal(
                            payloadBuf, payloadLen, isHevc, frameResyncScanLimit
                    ));
                    if (waitForKeyframe && isRecovery) {
                        waitForKeyframe = false;
                        recoveryUnlockSec++;
                        Log.w(tag, "recovery-unlock: seq=" + seqU32 + " key=" + frameIsKey
                                + SEP_PAYLOAD + payloadLen + SEP_QDECODE + decoder.pending);
                        if (!isHevc && !legacyAvcBootstrap) {
                            StreamNalUtils.AvcCsd csd = StreamNalUtils.extractAvcCsd(payloadBuf, payloadLen);
                            boolean spsOk = csd.sps == null || queueConfig(inputWait, codec, csd.sps);
                            boolean ppsOk = csd.pps == null || queueConfig(inputWait, codec, csd.pps);
                            if (!spsOk || !ppsOk) {
                                Log.w(tag, "recovery AVC: codec-config enqueue failed"
                                        + SEP_SPS + spsOk + SEP_PPS + ppsOk
                                        + SEP_SEQ + seqU32 + "; waiting for next keyframe");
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
                            decoder.onQueued();
                        } else {
                            // The frames after this one refer to it.
                            Log.w(tag, "decoder cannot take a frame; waiting for a full one" + SEP_SEQ + seqU32);
                            waitForKeyframe = true;
                            watchdog.onFrameUnusable(SystemClock.elapsedRealtime());
                            droppedSec++;
                        }
                    } else {
                        droppedSec++;
                        watchdog.onFrameUnusable(SystemClock.elapsedRealtime());
                        if (!isRecovery) {
                            waitGateDropsSec++;
                            if ((waitGateDropsSec & 31) == 1) {
                                Log.w(tag, "waitForKeyframe drop: seq=" + seqU32
                                        + SEP_PAYLOAD + payloadLen
                                        + " dropped=" + waitGateDropsSec
                                        + SEP_QDECODE + decoder.pending);
                            }
                        }
                    }
                    expectedSeq = seqU32 + 1;
                }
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
                VideoFrameCounters.Window window = frames.takeWindow();
                runtimeState.addDroppedTotal(droppedSec);
                runtimeState.addTooLateTotal(decoder.tooLate);
                if (watchdog.isShowing()) {
                    runtimeState.resetReconnectDelayMs();
                    statusListener.onStatus(stateStreaming, STATUS_SHOWING, bytes);
                } else {
                    statusListener.onStatus(stateConnecting, "receiving video, no picture yet", bytes);
                }
                statusListener.onStats(
                        "fps in/out: " + window.received + "/" + window.presented
                                + " | drops: " + runtimeState.getDroppedTotal()
                                + " | late: " + runtimeState.getTooLateTotal()
                                + " | q(d/r): " + decoder.pending + "/" + (decoder.stats.renderedCount > 0 ? 1 : 0)
                                + " | max_payload: " + (maxPayloadSeen / 1024) + "KB"
                                + " | reconnects: " + runtimeState.getReconnects()
                );
                double decodeMsP50 = StreamBufferMath.percentileMs(decodeNsBuf, Math.min(decodeNsBufN, 128), 0.50, decodeNsScratch);
                double decodeMsP95 = StreamBufferMath.percentileMs(decodeNsBuf, Math.min(decodeNsBufN, 128), 0.95, decodeNsScratch);
                double renderMsP95 = decoder.stats.presentationMetrics.renderP95Ms();
                int transportQueueDepth = StreamBufferMath.estimateTransportDepthFrames(
                        Math.max(0, input.available()), Math.max(512, maxPayloadSeen + frameHeaderSize));
                int queueDecodeDepth = Math.min(decodeQueueMaxFrames, decoder.pending);
                int queueRenderDepth = Math.min(renderQueueMaxFrames, decoder.stats.renderedCount > 0 ? 1 : 0);
                double sampleSeconds = Math.max(0.001, (nowMs - lastLog) / 1000.0);
                statusListener.onClientMetrics(new ClientMetricsSample(
                        window.received / sampleSeconds, window.decoded / sampleSeconds, window.presented / sampleSeconds,
                        (long) (bytes / sampleSeconds),
                        decodeMsP50, decodeMsP95, renderMsP95,
                        decoder.stats.presentationMetrics.frameTimeP95Ms(),
                        transportQueueDepth,
                        queueDecodeDepth,
                        queueRenderDepth,
                        0, runtimeState.getDroppedTotal(), runtimeState.getTooLateTotal(),
                        (runtimeState.getSessionConnectId() << 32) | (runtimeState.nextSampleSeq() & 0xFFFFFFFFL)
                ));
                if (Log.isLoggable(tag, Log.DEBUG)) {
                    Log.d(tag, String.format(Locale.US,
                            "[decode/framed] in=%d out=%d drop=%d late=%d"
                                    + " qD=%d/%d qR=%d dec_p95=%.1fms ren_p95=%.1fms"
                                    + " maxPayload=%d grow=%d flush=%d unlock=%d waitDrop=%d wakeProtect=%d"
                                    + " resync_ok=%d noPresent=%d reconn=%d",
                            window.received, window.presented, droppedSec, decoder.tooLate,
                            queueDecodeDepth, decodeQueueMaxFrames,
                            decoder.stats.renderedCount > 0 ? 1 : 0,
                            decodeMsP95, renderMsP95,
                            maxPayloadSeen, payloadGrowEvents, flushCountSec, recoveryUnlockSec, waitGateDropsSec, decoder.wakeBurstProtectRenders,
                            resyncSuccessSec, watchdog.queuedFrames(), runtimeState.getReconnects()));
                }
                bytes = 0;
                droppedSec = 0;
                decoder.tooLate = 0;
                maxPayloadSeen = 0;
                flushCountSec = 0;
                recoveryUnlockSec = 0;
                waitGateDropsSec = 0;
                decodeNsBufN = 0;
                decoder.stats.presentationMetrics.clearWindow();
                lastLog = nowMs;
            }
        }
    }

    private static boolean queueConfig(DecoderInputWait inputWait, MediaCodec codec, byte[] data)
            throws IOException {
        int inputIndex = inputWait.await();
        return inputIndex != DecoderInputWait.STOPPED
                && MediaCodecBridge.queueCodecConfig(codec, inputIndex, data);
    }

    private void onFramePresented(long nowMs) {
        runtimeState.onFramePresented(nowMs);
        if (watchdog.onFramePresented()) {
            statusListener.onStatus(stateStreaming, STATUS_SHOWING, 0);
        }
    }

    /** What the decoder of one connection still holds and what it has shown. */
    private final class Decoder implements DecoderInputWait.Decoder {
        private final boolean dropLateOutput;
        private final long wakeBurstIdleThresholdMs;
        private final MediaCodec.BufferInfo bufferInfo = new MediaCodec.BufferInfo();
        final MediaCodecBridge.DrainStats stats = new MediaCodecBridge.DrainStats();
        MediaCodec codec;
        /** An estimate of the frames inside the decoder; not every one comes out again. */
        int pending;
        private final VideoFrameCounters frames;
        long tooLate;
        /**
         * Rendered frames still to come that must not be dropped as late. This protects the first
         * typed character after a still phase.
         */
        int wakeBurstProtectRenders;
        private long lastDrainAttemptMs;
        private long lastProgressMs = SystemClock.elapsedRealtime();
        private long lastPresentMs = lastProgressMs;

        Decoder(boolean dropLateOutput, long wakeBurstIdleThresholdMs, VideoFrameCounters frames) {
            this.dropLateOutput = dropLateOutput;
            this.wakeBurstIdleThresholdMs = wakeBurstIdleThresholdMs;
            this.frames = frames;
        }

        void drainIfDue(long nowMs) {
            if (pending > 0 || lastDrainAttemptMs == 0L || nowMs - lastDrainAttemptMs >= DRAIN_IDLE_CHECK_MS) {
                // Longer with a full queue, so that the decoder can finish a frame.
                drain(nowMs, pending >= decodeQueueMaxFrames ? 16_000 : 12_000);
            } else {
                stats.reset();
            }
        }

        private void drain(long nowMs, long firstTimeoutUs) {
            MediaCodecBridge.drainLatestFrame(
                    codec,
                    bufferInfo,
                    stats,
                    dropLateOutput && wakeBurstProtectRenders <= 0,
                    firstTimeoutUs
            );
            lastDrainAttemptMs = nowMs;
            long doneMs = SystemClock.elapsedRealtime();
            pending = Math.max(0, pending - stats.releasedCount);
            if (stats.releasedCount > 0) {
                lastProgressMs = doneMs;
            } else if (pending >= decodeQueueMaxFrames && doneMs - lastProgressMs > 300) {
                pending = decodeQueueMaxFrames - 1;
            }
            frames.onOutput(stats.renderedCount, stats.droppedLateCount);
            if (stats.renderedCount > 0) {
                lastPresentMs = doneMs;
                onFramePresented(doneMs);
                wakeBurstProtectRenders = Math.max(0, wakeBurstProtectRenders - stats.renderedCount);
            }
            tooLate += stats.droppedLateCount;
        }

        void onQueued() {
            long nowMs = SystemClock.elapsedRealtime();
            watchdog.onFrameQueued(nowMs);
            if (pending == 0 && nowMs - lastPresentMs >= wakeBurstIdleThresholdMs) {
                wakeBurstProtectRenders = Math.max(wakeBurstProtectRenders, 2);
            }
            pending = Math.min(decodeQueueMaxFrames, pending + 1);
            lastProgressMs = nowMs;
        }

        @Override
        public int dequeueInput(long timeoutUs) {
            return codec.dequeueInputBuffer(timeoutUs);
        }

        @Override
        public void drainOutput() {
            drain(SystemClock.elapsedRealtime(), 0);
        }
    }
}
