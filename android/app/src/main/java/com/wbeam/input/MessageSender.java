package com.wbeam.input;

import android.util.Log;

import java.io.IOException;
import java.io.OutputStream;
import java.security.GeneralSecurityException;
import java.util.ArrayDeque;
import java.util.Iterator;

/**
 * Sends signed messages to the computer, on the connection that brings the picture: who this
 * app is, how large its picture can be, which frames it has shown, and what is done on them.
 * One per connection; the host releases everything when the connection ends.
 */
public final class MessageSender {
    private static final String TAG = "WBeamSender";
    /** The host releases what it has not heard of for a second. */
    private static final long REPEAT_MS = 250L;
    /** At most 20 SHOWN messages per second. */
    private static final long SHOWN_INTERVAL_MS = 50L;
    /**
     * Reached only when the connection stalls; old movements are worthless then. Large enough
     * for some seconds of a fast pen, whose line must not get holes on a short hiccup.
     */
    private static final int MAX_WAITING = 2_048;
    /** What has a position: each kind is merged and repeated on its own. */
    private static final int FINGERS = 0;
    private static final int PEN = 1;
    private static final int MOUSE = 2;
    private static final int KINDS = 3;

    private final OutputStream out;
    private final String key;
    private final long sessionId;
    private final ArrayDeque<byte[]> waiting = new ArrayDeque<>();
    private final byte[][] latest = new byte[KINDS][];
    /** The latest message of this kind only moved what was there. */
    private final boolean[] moving = new boolean[KINDS];
    private final long[] sentAtMs = new long[KINDS];
    private byte[] later;
    private long laterAtMs;
    private final PictureInput picture = new PictureInput(this);
    private long shownAtMs = -SHOWN_INTERVAL_MS;
    private int viewWidth;
    private int viewHeight;
    private boolean closed;

    /** {@code sessionId} is the one that the computer sent at the start of this connection. */
    public MessageSender(OutputStream out, String key, long sessionId) {
        this.out = out;
        this.key = key;
        this.sessionId = sessionId;
        waiting.add(ClientMessages.auth());
    }

    /** What the computer has to answer to the first message; only one with the key can. */
    public byte[] computerProof() throws GeneralSecurityException {
        return ClientMessages.computerProof(key, sessionId);
    }

    public void start() {
        Thread worker = new Thread(this::run, "wbeam-sender");
        worker.setDaemon(true);
        worker.start();
    }

    /** What happens on the picture goes through this. */
    public PictureInput picture() {
        return picture;
    }

    /** Discard only the interrupted stroke. Keep completed taps, AUTH and other message types. */
    synchronized void cancelFingers() {
        if (closed) {
            return;
        }
        for (Iterator<byte[]> old = waiting.descendingIterator(); old.hasNext(); ) {
            byte[] queued = old.next();
            if (kind(queued) == FINGERS) {
                if (!ClientMessages.anyFinger(queued)) {
                    break;
                }
                old.remove();
            }
        }
        offer(ClientMessages.CANCELLED);
    }

    /** A message about fingers, pen or mouse. */
    synchronized boolean offer(byte[] message) {
        if (closed) {
            return false;
        }
        int kind = kind(message);
        byte[] before = latest[kind];
        // The first message of a touch stays: it says when and where it went down.
        boolean wasMoving = moving[kind];
        moving[kind] = before != null && ClientMessages.onlyMoved(before, message);
        if (moving[kind] && wasMoving && waiting.peekLast() == before) {
            waiting.pollLast();
        } else if (waiting.size() >= MAX_WAITING) {
            // A discarded lift must not join gestures that reuse a pointer ID.
            boolean discardedFingers = false;
            for (Iterator<byte[]> old = waiting.iterator(); old.hasNext(); ) {
                byte[] queued = old.next();
                int queuedKind = kind(queued);
                if (queuedKind == FINGERS) {
                    discardedFingers = true;
                    old.remove();
                } else if (queuedKind >= 0 && queued != latest[queuedKind]) {
                    old.remove();
                }
            }
            if (discardedFingers) {
                waiting.addLast(ClientMessages.CANCELLED);
                moving[FINGERS] = false;
                if (kind != FINGERS && ClientMessages.anyFinger(latest[FINGERS])) {
                    waiting.addLast(latest[FINGERS]);
                }
            }
        }
        if (kind == PEN) {
            later = null;
        }
        waiting.addLast(message);
        latest[kind] = message;
        notifyAll();
        return true;
    }

    /** A message that is sent as it is, after those before it. */
    synchronized void post(byte[] message) {
        if (!closed) {
            waiting.addLast(message);
            notifyAll();
        }
    }

    /** Sends a message about the pen after a while, unless the pen is heard of before. */
    synchronized void later(byte[] message, long delayMs) {
        later = message;
        laterAtMs = nowMs() + delayMs;
        latest[PEN] = null;
        notifyAll();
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

    /** The text now on this device's clipboard, at most 60000 bytes of it. */
    public synchronized void clipboard(String text) {
        replace(ClientMessages.clipboard(text));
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

    /** The next message, or what rests on the screen again. Null at the end. */
    synchronized byte[] next() {
        while (!closed) {
            long nowMs = nowMs();
            if (later != null && nowMs >= laterAtMs) {
                waiting.addLast(later);
                later = null;
            }
            long sleepMs = later != null ? laterAtMs - nowMs : 0L;
            for (int kind = 0; kind < KINDS; kind++) {
                byte[] last = latest[kind];
                if (last == null || !holds(last) || waiting.contains(last)) {
                    continue;
                }
                long left = sentAtMs[kind] + REPEAT_MS - nowMs;
                if (left <= 0) {
                    sentAtMs[kind] = nowMs;
                    return ClientMessages.again(nowMs, last);
                }
                sleepMs = sleepMs == 0L ? left : Math.min(sleepMs, left);
            }
            byte[] message = waiting.pollFirst();
            if (message != null) {
                if (kind(message) >= 0) {
                    sentAtMs[kind(message)] = nowMs;
                }
                return message;
            }
            try {
                wait(sleepMs);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return null;
            }
        }
        return null;
    }

    /** The messages that wait to be sent. */
    synchronized int waitingCount() {
        return waiting.size();
    }

    private static int kind(byte[] message) {
        switch (message[0]) {
            case ClientMessages.TYPE_TOUCH:
            case ClientMessages.TYPE_CANCEL:
                return FINGERS;
            case ClientMessages.TYPE_PEN:
                return PEN;
            case ClientMessages.TYPE_MOUSE:
                return MOUSE;
            default:
                return -1;
        }
    }

    private static boolean holds(byte[] message) {
        switch (message[0]) {
            case ClientMessages.TYPE_PEN:
                return ClientMessages.penFlags(message) != 0;
            case ClientMessages.TYPE_MOUSE:
                return ClientMessages.mouseButtons(message) != 0;
            default:
                return ClientMessages.anyFinger(message);
        }
    }

    /** The clock of {@link android.view.MotionEvent#getEventTime()}. */
    private static long nowMs() {
        return System.nanoTime() / 1_000_000L;
    }
}
