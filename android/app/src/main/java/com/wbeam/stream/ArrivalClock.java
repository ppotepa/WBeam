package com.wbeam.stream;

/**
 * Timestamps for the decoder: the moment a frame arrived, always increasing.
 *
 * <p>Android shows a frame no earlier than its timestamp. The sender's own times are no good
 * for that: the first frame of a connection is often an old one, so a timeline that starts
 * there keeps every later frame waiting for as long as that one was old.
 */
final class ArrivalClock {
    private long previousUs = -1L;

    /** {@code nowUs} is from System.nanoTime(), the clock that the display uses. */
    long next(long nowUs) {
        previousUs = Math.max(nowUs, previousUs + 1L);
        return previousUs;
    }
}
