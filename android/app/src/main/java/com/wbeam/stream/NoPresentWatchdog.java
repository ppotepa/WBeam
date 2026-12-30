package com.wbeam.stream;

/**
 * Notices a decoder that takes frames but no longer shows any.
 *
 * <p>The clock starts at the oldest frame that was not followed by a presented
 * one. Without such a frame nothing is late: a still desktop sends no frames,
 * and silence on the wire says nothing about the decoder.
 *
 * <p>One instance covers one connection. Times are supplied by the caller. Synchronized, because
 * frames are queued and shown on different threads.
 */
final class NoPresentWatchdog {
    enum Step { NONE, FLUSH, RECONNECT }

    private static final long NOT_WAITING = -1L;

    private final long flushMs;
    private final long afterFlushMs;
    private final long firstPictureMs;
    private final int minQueuedForFlush;

    private double scale = 1.0;
    private long waitingSinceMs = NOT_WAITING;
    private int queuedFrames;
    private boolean showing;
    private boolean flushed;
    private int framesSinceScaleUpdate;

    /**
     * @param flushMs           wait before the decoder is flushed
     * @param afterFlushMs      wait for a picture after a flush before reconnecting
     * @param firstPictureMs    wait for the first picture before reconnecting
     * @param minQueuedForFlush queued frames without output that count as a stall; more than a
     *                          healthy decoder holds back until it gets further input
     */
    NoPresentWatchdog(long flushMs, long afterFlushMs, long firstPictureMs, int minQueuedForFlush) {
        this.flushMs = flushMs;
        this.afterFlushMs = afterFlushMs;
        this.firstPictureMs = firstPictureMs;
        this.minQueuedForFlush = minQueuedForFlush;
    }

    /** Stretches all waits for devices that decode slowly. */
    synchronized void setScale(double nextScale) {
        scale = Math.max(1.0, nextScale);
    }

    synchronized void onFrameQueued(long nowMs) {
        startWaiting(nowMs);
        queuedFrames++;
        framesSinceScaleUpdate++;
    }

    /** The one-second statistics window may contain fewer than 64 pictures. */
    synchronized boolean scaleUpdateDue(int samplesInWindow) {
        if (framesSinceScaleUpdate < 64 || samplesInWindow <= 8) {
            return false;
        }
        framesSinceScaleUpdate = 0;
        return true;
    }

    /** A frame arrived but cannot be decoded before a keyframe. */
    synchronized void onFrameUnusable(long nowMs) {
        startWaiting(nowMs);
    }

    /** Returns true when the picture has just become visible. */
    synchronized boolean onFramePresented() {
        boolean becameVisible = !showing;
        showing = true;
        flushed = false;
        queuedFrames = 0;
        waitingSinceMs = NOT_WAITING;
        return becameVisible;
    }

    synchronized void onFlushed(long nowMs) {
        showing = false;
        flushed = true;
        queuedFrames = 0;
        waitingSinceMs = nowMs;
    }

    /** True while this connection has a picture on the screen. */
    synchronized boolean isShowing() {
        return showing;
    }

    /** True when the decoder was flushed and has shown nothing since. */
    synchronized boolean hasFlushed() {
        return flushed;
    }

    synchronized int queuedFrames() {
        return queuedFrames;
    }

    synchronized long waitedMs(long nowMs) {
        return waitingSinceMs == NOT_WAITING ? 0L : Math.max(0L, nowMs - waitingSinceMs);
    }

    synchronized Step check(long nowMs) {
        if (waitingSinceMs == NOT_WAITING) {
            return Step.NONE;
        }
        double waited = waitedMs(nowMs);
        if (flushed) {
            return waited >= afterFlushMs * scale ? Step.RECONNECT : Step.NONE;
        }
        if (queuedFrames >= minQueuedForFlush && waited >= flushMs * scale) {
            return Step.FLUSH;
        }
        return !showing && waited >= firstPictureMs * scale ? Step.RECONNECT : Step.NONE;
    }

    private void startWaiting(long nowMs) {
        if (waitingSinceMs == NOT_WAITING) {
            waitingSinceMs = nowMs;
        }
    }
}
