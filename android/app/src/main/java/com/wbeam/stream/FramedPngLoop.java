package com.wbeam.stream;

import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.StatusListener;

import java.io.IOException;
import java.io.InputStream;
import java.net.SocketTimeoutException;
import java.util.Locale;

final class FramedPngLoop {
    private static final long BACKLOG_CHECK_INTERVAL_MS = 100L;
    private static final String STATUS_SHOWING = "showing the picture";

    interface RuntimeState {
        boolean isRunning();
        long getDroppedTotal();
        void addDroppedTotal(long delta);
        long getTooLateTotal();
        long getReconnects();
        long getSessionConnectId();
        long nextSampleSeq();
        void resetReconnectDelayMs();
        void onFramePresented(long nowMs);
    }

    @SuppressWarnings("java:S107")
    public static class Config {
        final String tag;
        final Surface surface;
        final StatusListener statusListener;
        final RuntimeState runtimeState;
        final long frameUs;
        final int frameHeaderSize;
        final int frameMagic;
        final int frameResyncScanLimit;
        final int frameFlagKeyframe;
        final int framePayloadHardCap;
        final long noPresentHardResetMs;
        final String stateConnecting;
        final String stateStreaming;
        final int frameBufferBudgetFrames;

        Config(
                String tag,
                Surface surface,
                StatusListener statusListener,
                RuntimeState runtimeState,
                long frameUs,
                int frameHeaderSize,
                int frameMagic,
                int frameResyncScanLimit,
                int frameFlagKeyframe,
                int framePayloadHardCap,
                long noPresentHardResetMs,
                String stateConnecting,
                String stateStreaming,
                int frameBufferBudgetFrames
        ) {
            this.tag = tag;
            this.surface = surface;
            this.statusListener = statusListener;
            this.runtimeState = runtimeState;
            this.frameUs = frameUs;
            this.frameHeaderSize = frameHeaderSize;
            this.frameMagic = frameMagic;
            this.frameResyncScanLimit = frameResyncScanLimit;
            this.frameFlagKeyframe = frameFlagKeyframe;
            this.framePayloadHardCap = framePayloadHardCap;
            this.noPresentHardResetMs = noPresentHardResetMs;
            this.stateConnecting = stateConnecting;
            this.stateStreaming = stateStreaming;
            this.frameBufferBudgetFrames = frameBufferBudgetFrames;
        }
    }

    private final Config config;

    FramedPngLoop(Config config) {
        this.config = config;
    }

    void run(InputStream input, byte[] hdrBuf, byte[] payloadBuf, boolean isUltraMode) throws IOException {
        RunContext ctx = new RunContext(config, hdrBuf, payloadBuf, isUltraMode);
        PngSurfaceRenderer pngRenderer = new PngSurfaceRenderer(config.surface);

        while (config.runtimeState.isRunning()) {
            try {
                WbtpFrameIo.awaitByte(input);
            } catch (SocketTimeoutException stillScreen) {
                continue;
            }
            WbtpProtocol.FrameHeader frameHeader = readFrameHeader(input, ctx.hdrBuf);
            if (frameHeader.resynced) {
                ctx.resyncSuccessSec++;
            }

            long seqU32 = frameHeader.seqU32;

            if (ctx.expectedSeq < 0) {
                ctx.expectedSeq = seqU32;
            }

            WbtpPayloadBuffer.validatePayloadLength(frameHeader.payloadLen, config.framePayloadHardCap);
            if (!isFrameEligible(seqU32, ctx)) {
                // A rejected header still owns a payload on this byte stream.
                WbtpFrameIo.skipFully(input, ctx.skipScratch, frameHeader.payloadLen);
                ctx.bytes += config.frameHeaderSize + frameHeader.payloadLen;
                continue;
            }

            byte[] newPayloadBuf = ensurePayloadCapacity(ctx.payloadBuf, frameHeader.payloadLen, ctx);
            ctx.payloadBuf = newPayloadBuf;
            ctx.maxPayloadSeen = Math.max(ctx.maxPayloadSeen, frameHeader.payloadLen);

            WbtpFrameIo.readFully(input, ctx.payloadBuf, frameHeader.payloadLen);
            ctx.bytes += config.frameHeaderSize + frameHeader.payloadLen;

            skipBacklogFramesIfNeeded(input, ctx);

            processFrame(pngRenderer, frameHeader.payloadLen, seqU32, ctx);

            handlePeriodicLogging(input, ctx);
        }
    }

    private WbtpProtocol.FrameHeader readFrameHeader(InputStream input, byte[] hdrBuf) throws IOException {
        return WbtpProtocol.readFrameHeader(
                input,
                hdrBuf,
                config.frameHeaderSize,
                config.frameMagic,
                config.frameResyncScanLimit,
                config.frameFlagKeyframe
        );
    }

    private boolean isFrameEligible(long seqU32, RunContext ctx) {
        if (seqU32 < ctx.expectedSeq) {
            ctx.droppedSec++;
            return false;
        }
        if (seqU32 > ctx.expectedSeq + ctx.seqGapBudget) {
            ctx.expectedSeq = seqU32;
        }
        return true;
    }

    private byte[] ensurePayloadCapacity(byte[] payloadBuf, int payloadLen, RunContext ctx) throws IOException {
        WbtpPayloadBuffer.validatePayloadLength(payloadLen, config.framePayloadHardCap);
        byte[] grownPayloadBuf = WbtpPayloadBuffer.ensureCapacity(
                payloadBuf,
                payloadLen,
                config.framePayloadHardCap,
                config.tag,
                "WBTP PNG payload buffer grow "
        );
        if (grownPayloadBuf != payloadBuf) {
            ctx.payloadGrowEvents++;
        }
        return grownPayloadBuf;
    }

    private void skipBacklogFramesIfNeeded(InputStream input, RunContext ctx) throws IOException {
        if (!ctx.dropBacklogFrames) {
            return;
        }
        long nowMs = SystemClock.elapsedRealtime();
        if (ctx.lastBacklogCheckMs > 0L
                && (nowMs - ctx.lastBacklogCheckMs) < BACKLOG_CHECK_INTERVAL_MS) {
            return;
        }
        ctx.lastBacklogCheckMs = nowMs;

        int payloadEstimate = Math.max(8 * 1024, ctx.maxPayloadSeen + config.frameHeaderSize);
        int backlogBytes = Math.max(0, input.available());
        int backlogFramesEstimate = payloadEstimate > 0 ? (backlogBytes / payloadEstimate) : 0;
        int skippedBacklog = 0;

        while (backlogFramesEstimate > config.frameBufferBudgetFrames) {
            WbtpProtocol.FrameHeader skippedFrameHeader = readFrameHeader(input, ctx.hdrBuf);
            if (skippedFrameHeader.resynced) {
                ctx.resyncSuccessSec++;
            }

            long nextLen = skippedFrameHeader.payloadLen;
            ctx.maxPayloadSeen = Math.max(ctx.maxPayloadSeen, (int) nextLen);

            WbtpPayloadBuffer.validatePayloadLength((int) nextLen, config.framePayloadHardCap);
            WbtpFrameIo.skipFully(input, ctx.skipScratch, (int) nextLen);
            ctx.bytes += config.frameHeaderSize + nextLen;
            skippedBacklog++;

            payloadEstimate = Math.max(8 * 1024, ctx.maxPayloadSeen + config.frameHeaderSize);
            backlogBytes = Math.max(0, input.available());
            backlogFramesEstimate = payloadEstimate > 0 ? (backlogBytes / payloadEstimate) : 0;
        }

        if (skippedBacklog > 0) {
            ctx.droppedSec += skippedBacklog;
        }
    }

    private void processFrame(PngSurfaceRenderer pngRenderer, int payloadLen, long seqU32, RunContext ctx) {
        PngSurfaceRenderer.RenderResult renderResult = pngRenderer.render(ctx.payloadBuf, payloadLen);
        if (renderResult.rendered) {
            ctx.outFrames++;
            ctx.failingSinceMs = 0L;
            config.runtimeState.onFramePresented(SystemClock.elapsedRealtime());
            if (!ctx.showing) {
                ctx.showing = true;
                config.statusListener.onStatus(config.stateStreaming, STATUS_SHOWING, 0);
            }
            ctx.presentationMetrics.record(renderResult.presentedAtNs - renderResult.renderNs,
                    renderResult.presentedAtNs);
            ctx.expectedSeq = seqU32 + 1;
        } else {
            ctx.droppedSec++;
            ctx.expectedSeq = seqU32 + 1;
        }

        ctx.decodeNsBuf[(ctx.decodeNsBufN++) & 127] = renderResult.decodeNs;
        ctx.inFrames++;

        if (renderResult.rendered) {
            return;
        }
        // Counted from the first frame that could not be shown, not from the last
        // picture: a still screen sends nothing for as long as it is still.
        long nowMs = SystemClock.elapsedRealtime();
        if (ctx.failingSinceMs == 0L) {
            ctx.failingSinceMs = nowMs;
        } else if (nowMs - ctx.failingSinceMs >= config.noPresentHardResetMs) {
            throw new IllegalStateException("no PNG frame shown for " + (nowMs - ctx.failingSinceMs) + "ms");
        }
    }

    private void handlePeriodicLogging(InputStream input, RunContext ctx) throws IOException {
        long nowMs = SystemClock.elapsedRealtime();
        if (nowMs - ctx.lastLog < 1000) {
            return;
        }

        config.runtimeState.addDroppedTotal(ctx.droppedSec);
        if (ctx.showing) {
            config.runtimeState.resetReconnectDelayMs();
        }

        int payloadEstimate = Math.max(8 * 1024, ctx.maxPayloadSeen + config.frameHeaderSize);
        int backlogBytes = Math.max(0, input.available());
        int backlogFramesEstimate = payloadEstimate > 0 ? (backlogBytes / payloadEstimate) : 0;

        config.statusListener.onStatus(
                ctx.showing ? config.stateStreaming : config.stateConnecting,
                ctx.showing ? STATUS_SHOWING : "receiving video, no picture yet",
                ctx.bytes
        );
        config.statusListener.onStats(
                "fps in/out: " + ctx.inFrames + "/" + ctx.outFrames
                        + " | drops: " + config.runtimeState.getDroppedTotal()
                        + " | late: " + config.runtimeState.getTooLateTotal()
                        + " | q(d/r): " + Math.min(backlogFramesEstimate, config.frameBufferBudgetFrames) + "/0"
                        + " | max_payload: " + (ctx.maxPayloadSeen / 1024) + "KB"
                        + " | reconnects: " + config.runtimeState.getReconnects()
        );

        double decodeMsP50 = StreamBufferMath.percentileMs(ctx.decodeNsBuf, Math.min(ctx.decodeNsBufN, 128), 0.50, ctx.decodeNsScratch);
        double decodeMsP95 = StreamBufferMath.percentileMs(ctx.decodeNsBuf, Math.min(ctx.decodeNsBufN, 128), 0.95, ctx.decodeNsScratch);
        int transportQueueDepth = Math.min(16, backlogFramesEstimate);
        double sampleSeconds = Math.max(0.001, (nowMs - ctx.lastLog) / 1000.0);
        config.statusListener.onClientMetrics(new ClientMetricsSample(
                ctx.inFrames / sampleSeconds, ctx.inFrames / sampleSeconds,
                ctx.outFrames / sampleSeconds, (long) (ctx.bytes / sampleSeconds),
                decodeMsP50, decodeMsP95, ctx.presentationMetrics.renderP95Ms(),
                ctx.presentationMetrics.frameTimeP95Ms(),
                transportQueueDepth,
                0,
                0,
                0, config.runtimeState.getDroppedTotal(), config.runtimeState.getTooLateTotal(),
                (config.runtimeState.getSessionConnectId() << 32) | (config.runtimeState.nextSampleSeq() & 0xFFFFFFFFL)
        ));

        if (Log.isLoggable(config.tag, Log.DEBUG)) {
            Log.d(config.tag, String.format(Locale.US,
                    "[decode/framed/png] in=%d out=%d drop=%d dec_p95=%.1fms maxPayload=%d grow=%d resync_ok=%d resync_fail=%d reconn=%d",
                    ctx.inFrames, ctx.outFrames, ctx.droppedSec, decodeMsP95,
                    ctx.maxPayloadSeen, ctx.payloadGrowEvents, ctx.resyncSuccessSec, ctx.resyncFailSec, config.runtimeState.getReconnects()));
        }

        ctx.bytes = 0;
        ctx.inFrames = 0;
        ctx.outFrames = 0;
        ctx.droppedSec = 0;
        ctx.maxPayloadSeen = 0;
        ctx.payloadGrowEvents = 0;
        ctx.resyncSuccessSec = 0;
        ctx.resyncFailSec = 0;
        ctx.decodeNsBufN = 0;
        ctx.presentationMetrics.clearWindow();
        ctx.lastLog = nowMs;
    }

    private static class RunContext {
        long bytes = 0L;
        long inFrames = 0L;
        long outFrames = 0L;
        long droppedSec = 0L;
        final PresentationMetrics presentationMetrics = new PresentationMetrics();
        long[] decodeNsBuf = new long[128];
        long[] decodeNsScratch = new long[128];
        int decodeNsBufN = 0;
        int maxPayloadSeen = 0;
        long payloadGrowEvents = 0L;
        long resyncSuccessSec = 0L;
        long resyncFailSec = 0L;
        long lastLog = SystemClock.elapsedRealtime();
        long failingSinceMs = 0L;
        boolean showing = false;
        long expectedSeq = -1L;
        long lastBacklogCheckMs = 0L;
        final int seqGapBudget;
        final boolean dropBacklogFrames;
        final byte[] skipScratch = new byte[16 * 1024];
        byte[] hdrBuf;
        byte[] payloadBuf;

        RunContext(Config config, byte[] hdrBuf, byte[] payloadBuf, boolean isUltraMode) {
            this.hdrBuf = hdrBuf;
            this.payloadBuf = payloadBuf;
            this.seqGapBudget = StreamBufferMath.computeSeqGapBudget(config.frameUs, isUltraMode);
            this.dropBacklogFrames = isUltraMode;
        }
    }
}
