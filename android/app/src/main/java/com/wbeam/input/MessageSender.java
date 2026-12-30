package com.wbeam.input;

import android.util.Log;
import android.view.MotionEvent;

import java.io.IOException;
import java.io.OutputStream;
import java.security.GeneralSecurityException;
import java.util.ArrayDeque;
import java.util.Iterator;

/**
 * Sends signed messages to the computer, on the connection that brings the picture: who this
 * app is, how large its picture can be, which frames it has shown, and the touches on them.
 * One per connection; the host releases every finger when the connection ends.
 */
public final class MessageSender {
    private static final String TAG = "WBeamSender";
    /** The host releases a finger it has not heard of for a second. */
    private static final long REPEAT_MS = 250L;
    /** At most 20 SHOWN messages per second. */
    private static final long SHOWN_INTERVAL_MS = 50L;
    /** Reached only when the connection stalls; old movements are worthless then. */
    private static final int MAX_WAITING = 64;

    private final OutputStream out;
    private final String key;
    private final long sessionId;
    private final ArrayDeque<byte[]> waiting = new ArrayDeque<>();
    private byte[] latestTouch = ClientMessages.CANCELLED;
    /** The latest touch message only moved the fingers. */
    private boolean moving;
    private long touchSentAtMs;
    private long shownAtMs = -SHOWN_INTERVAL_MS;
    private int viewWidth;
    private int viewHeight;
    private boolean closed;
    /** Android took a finger back; nothing more is sent until the next gesture begins. */
    private boolean withdrawn;

    /** {@code sessionId} is the one that the computer sent at the start of this connection. */
    public MessageSender(OutputStream out, String key, long sessionId) {
        this.out = out;
        this.key = key;
        this.sessionId = sessionId;
        waiting.add(ClientMessages.auth());
    }

    public void start() {
        Thread worker = new Thread(this::run, "wbeam-sender");
        worker.setDaemon(true);
        worker.start();
    }

    public void touch(MotionEvent event, int width, int height) {
        gesture(event.getActionMasked(), event.getFlags(), ClientMessages.fromEvent(event, width, height));
    }

    /**
     * A finger that Android withdraws, a palm for example, ends the whole gesture as cancelled.
     * A finger that is merely missing from a message counts as lifted, which would click.
     */
    synchronized void gesture(int action, int flags, byte[] fingers) {
        if (action == MotionEvent.ACTION_DOWN) {
            withdrawn = false;
        }
        if (withdrawn) {
            return;
        }
        withdrawn = (flags & MotionEvent.FLAG_CANCELED) != 0;
        offerTouch(withdrawn ? ClientMessages.CANCELLED : fingers);
    }

    synchronized boolean offerTouch(byte[] message) {
        if (closed) {
            return false;
        }
        // The first message of a finger stays: it says when and where it went down.
        boolean wasMoving = moving;
        moving = ClientMessages.sameFingers(latestTouch, message);
        if (moving && wasMoving && waiting.peekLast() == latestTouch) {
            waiting.pollLast();
        } else if (waiting.size() >= MAX_WAITING) {
            // Keeps the end state right: the last message says who is down now.
            for (Iterator<byte[]> old = waiting.iterator(); old.hasNext(); ) {
                if (ClientMessages.isTouch(old.next())) {
                    old.remove();
                }
            }
        }
        waiting.addLast(message);
        latestTouch = message;
        notifyAll();
        return true;
    }

    /** The pixels the picture can fill; only a change is sent. */
    public synchronized void view(int width, int height) {
        if (width <= 0 || height <= 0 || (width == viewWidth && height == viewHeight)) {
            return;
        }
        viewWidth = width;
        viewHeight = height;
        replace(ClientMessages.view(width, height));
    }

    public void shown(long seq) {
        shown(seq, nowMs());
    }

    synchronized void shown(long seq, long nowMs) {
        if (nowMs - shownAtMs >= SHOWN_INTERVAL_MS) {
            shownAtMs = nowMs;
            replace(ClientMessages.shown(seq));
        }
    }

    /** Queues a message of which only the newest counts. */
    private void replace(byte[] message) {
        if (closed) {
            return;
        }
        for (Iterator<byte[]> old = waiting.iterator(); old.hasNext(); ) {
            if (old.next()[0] == message[0]) {
                old.remove();
            }
        }
        waiting.addLast(message);
        notifyAll();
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
                out.write(ClientMessages.seal(key, sessionId, number, message));
                out.flush();
            }
        } catch (IOException | GeneralSecurityException e) {
            Log.i(TAG, "sending ended: " + e.getMessage());
        } finally {
            close();
        }
    }

    /** The next message, or the current touch again while a finger rests. Null at the end. */
    synchronized byte[] next() {
        while (!closed) {
            boolean resting = ClientMessages.anyFinger(latestTouch) && !waiting.contains(latestTouch);
            long left = touchSentAtMs + REPEAT_MS - nowMs();
            if (resting && left <= 0) {
                touchSentAtMs = nowMs();
                return ClientMessages.at(touchSentAtMs, latestTouch);
            }
            byte[] message = waiting.pollFirst();
            if (message != null) {
                if (ClientMessages.isTouch(message)) {
                    touchSentAtMs = nowMs();
                }
                return message;
            }
            try {
                wait(resting ? left : 0L);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return null;
            }
        }
        return null;
    }

    /** The clock of {@link MotionEvent#getEventTime()}. */
    private static long nowMs() {
        return System.nanoTime() / 1_000_000L;
    }
}
