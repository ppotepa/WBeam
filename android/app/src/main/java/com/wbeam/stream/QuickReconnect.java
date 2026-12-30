package com.wbeam.stream;

/**
 * A computer that gets a new picture size, after a turn of the device for example, ends the video
 * connection once the new picture is ready. The app then connects again at once, without the
 * pause of a lost connection; only a few times in a row, so that a computer that keeps closing
 * is not asked without end.
 */
final class QuickReconnect {
    /** The computer waits for the last size and builds the new picture first. */
    static final long WINDOW_MS = 8_000L;
    static final int MAX_IN_A_ROW = 3;

    private int width;
    private int height;
    private long changedAtMs = -WINDOW_MS;
    private int inARow;

    /** The size of the picture area that the computer is told now. */
    synchronized void onView(int nextWidth, int nextHeight, long nowMs) {
        if (nextWidth == width && nextHeight == height) {
            return;
        }
        width = nextWidth;
        height = nextHeight;
        changedAtMs = nowMs;
        inARow = 0;
    }

    /** Whether the connection that the computer just closed is to be made again at once. */
    synchronized boolean take(long nowMs) {
        if (nowMs - changedAtMs >= WINDOW_MS || inARow >= MAX_IN_A_ROW) {
            inARow = 0;
            return false;
        }
        inARow++;
        return true;
    }
}
