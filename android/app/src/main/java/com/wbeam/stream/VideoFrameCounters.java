package com.wbeam.stream;

import java.util.concurrent.atomic.AtomicLong;

/** One connection. Only the surface callback runs outside the decoder thread. */
final class VideoFrameCounters {
    private final boolean observeSurface;
    private final AtomicLong presented = new AtomicLong();
    private long received;
    private long decoded;

    VideoFrameCounters(boolean observeSurface) {
        this.observeSurface = observeSurface;
    }

    void onReceived() {
        received++;
    }

    void onOutput(int submitted, int discardedLate) {
        decoded += submitted + discardedLate;
        if (!observeSurface) {
            presented.addAndGet(submitted);
        }
    }

    void onSurfaceRendered() {
        if (observeSurface) {
            presented.incrementAndGet();
        }
    }

    Window takeWindow() {
        // Callbacks can arrive in batches after the release window. Count each
        // exactly once, including callbacks racing with this window boundary.
        Window sample = new Window(received, decoded, presented.getAndSet(0));
        received = 0;
        decoded = 0;
        return sample;
    }

    static final class Window {
        final long received;
        final long decoded;
        final long presented;

        Window(long received, long decoded, long presented) {
            this.received = received;
            this.decoded = decoded;
            this.presented = presented;
        }
    }
}
