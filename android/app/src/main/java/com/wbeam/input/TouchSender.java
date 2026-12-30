package com.wbeam.input;

import android.util.Log;
import android.view.MotionEvent;

import java.io.IOException;
import java.io.OutputStream;
import java.security.GeneralSecurityException;
import java.util.ArrayDeque;

/**
 * Sends touches on the picture to the computer, on the connection that brings the picture.
 * One per connection; the host releases every finger when the connection ends.
 */
public final class TouchSender {
    private static final String TAG = "WBeamTouch";
    /** The host releases a finger it has not heard of for a second. */
    private static final long REPEAT_MS = 250L;
    /** Reached only when the connection stalls; old movements are worthless then. */
    private static final int MAX_WAITING = 64;

    private final OutputStream out;
    private final String key;
    private final long sessionId;
    private final ArrayDeque<byte[]> waiting = new ArrayDeque<>();
    private byte[] latest = TouchMessages.CANCELLED;
    /** The latest message only moved the fingers. */
    private boolean moving;
    private boolean closed;

    /** {@code sessionId} is the one that the computer sent at the start of this connection. */
    public TouchSender(OutputStream out, String key, long sessionId) {
        this.out = out;
        this.key = key;
        this.sessionId = sessionId;
    }

    public void start() {
        Thread worker = new Thread(this::run, "wbeam-touch");
        worker.setDaemon(true);
        worker.start();
    }

    public void send(MotionEvent event, int width, int height) {
        offer(TouchMessages.fromEvent(event, width, height));
    }

    synchronized boolean offer(byte[] message) {
        if (closed) {
            return false;
        }
        // Do not replay old presses after focus loss, rotation or a system gesture.
        if (message == TouchMessages.CANCELLED) {
            waiting.clear();
            moving = false;
        }
        // The first message of a finger stays: it says when and where it went down.
        boolean wasMoving = moving;
        moving = TouchMessages.sameFingers(latest, message);
        if (moving && wasMoving && !waiting.isEmpty()) {
            waiting.pollLast();
        } else if (waiting.size() >= MAX_WAITING) {
            // A discarded lift/cancel must not join two gestures with reused pointer IDs.
            waiting.clear();
            waiting.addLast(TouchMessages.CANCELLED);
            moving = false;
        }
        waiting.addLast(message);
        latest = message;
        notifyAll();
        return true;
    }

    public synchronized void close() {
        closed = true;
        waiting.clear();
        notifyAll();
    }

    private void run() {
        try {
            byte[] message;
            for (long number = 0; (message = next()) != null; number++) {
                out.write(TouchMessages.seal(key, sessionId, number, message));
                out.flush();
            }
        } catch (IOException | GeneralSecurityException e) {
            Log.i(TAG, "touch ended: " + e.getMessage());
        } finally {
            close();
        }
    }

    /** The next message, or the current one again while a finger rests. Null at the end. */
    synchronized byte[] next() {
        long waitUntil = nowMs() + REPEAT_MS;
        while (!closed && waiting.isEmpty()) {
            boolean resting = TouchMessages.anyFinger(latest);
            long left = waitUntil - nowMs();
            if (resting && left <= 0) {
                return TouchMessages.at(nowMs(), latest);
            }
            try {
                wait(resting ? left : 0L);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return null;
            }
            if (!resting) {
                waitUntil = nowMs() + REPEAT_MS;
            }
        }
        return closed ? null : waiting.pollFirst();
    }

    /** The clock of {@link MotionEvent#getEventTime()}. */
    private static long nowMs() {
        return System.nanoTime() / 1_000_000L;
    }
}
