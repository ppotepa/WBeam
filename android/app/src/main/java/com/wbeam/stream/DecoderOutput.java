package com.wbeam.stream;

import java.util.concurrent.locks.ReentrantLock;

/**
 * Takes the decoder's pictures out on a thread of its own, so that each one goes to the screen
 * the moment it is finished and not when the next frame arrives. When several are ready at once,
 * only the newest is shown.
 */
final class DecoderOutput {
    /** MediaCodec.INFO_TRY_AGAIN_LATER. */
    static final int NOTHING = -1;
    /** Also how long {@link #flush} and {@link #close} may have to wait. */
    private static final long WAIT_US = 20_000L;

    /** The output side of the decoder. */
    interface Codec {
        /**
         * The index of a finished buffer, {@link #NOTHING} when none came within the timeout, or
         * another negative number for news about the format.
         */
        int dequeue(long timeoutUs);

        /** Whether the buffer dequeued last holds a picture. */
        boolean isPicture();

        /** The time stamp of the buffer dequeued last. */
        long ptsUs();

        void release(int index, boolean show);
    }

    /** Called on the output thread. */
    interface Listener {
        /** A newer picture was ready, so this one is not shown. */
        void onSkipped();

        /** The picture with this time stamp went to the surface. */
        void onShown(long ptsUs, long releaseStartNs, long releaseEndNs);
    }

    private final Codec codec;
    private final Listener listener;
    private final Thread thread = new Thread(this::run, "wbeam-decoder-output");
    /** Fair, so that a flush is not kept waiting by the next round. */
    private final ReentrantLock lock = new ReentrantLock(true);
    private volatile boolean running = true;
    private volatile RuntimeException failure;

    DecoderOutput(Codec codec, Listener listener) {
        this.codec = codec;
        this.listener = listener;
    }

    void start() {
        thread.start();
    }

    /** Runs a flush of the decoder while this side does not touch it. */
    void flush(Runnable flushCodec) {
        lock.lock();
        try {
            flushCodec.run();
        } finally {
            lock.unlock();
        }
    }

    /** After this returns the decoder is not used from here any more and may be released. */
    void close() {
        running = false;
        lock.lock();
        lock.unlock();
    }

    /** @throws DecoderException when the decoder failed on this side */
    void throwIfFailed() throws DecoderException {
        RuntimeException cause = failure;
        if (cause != null) {
            throw new DecoderException("decoder output failed", cause);
        }
    }

    private void run() {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);
        while (running) {
            lock.lock();
            try {
                if (running) {
                    showNewest(codec, listener, WAIT_US);
                }
            } catch (RuntimeException e) {
                failure = e;
                return;
            } finally {
                lock.unlock();
            }
        }
    }

    /** Takes out everything that is finished and shows the last picture of it. */
    static void showNewest(Codec codec, Listener listener, long timeoutUs) {
        int newest = NOTHING;
        long newestPtsUs = 0L;
        for (int index = codec.dequeue(timeoutUs); index != NOTHING; index = codec.dequeue(0L)) {
            if (index < 0) {
                continue;
            }
            if (!codec.isPicture()) {
                codec.release(index, false);
                continue;
            }
            if (newest >= 0) {
                codec.release(newest, false);
                listener.onSkipped();
            }
            newest = index;
            newestPtsUs = codec.ptsUs();
        }
        if (newest >= 0) {
            long startNs = System.nanoTime();
            codec.release(newest, true);
            listener.onShown(newestPtsUs, startNs, System.nanoTime());
        }
    }
}
