package com.wbeam.stream;

import org.junit.Test;

import java.io.IOException;

import static org.junit.Assert.*;

public class DecoderInputWaitTest {
    private static final int BUFFER = 3;

    /** A decoder whose input buffers stay full for a number of tries. */
    private static final class FakeDecoder implements DecoderInputWait.Decoder {
        long nowMs = 10_000L;
        int fullTries;
        int tries;
        long firstTimeoutUs;
        int stopAfterTries = Integer.MAX_VALUE;

        @Override public int dequeueInput(long timeoutUs) {
            if (tries++ == 0) {
                firstTimeoutUs = timeoutUs;
            }
            if (tries > fullTries) {
                return BUFFER;
            }
            nowMs += Math.max(1L, timeoutUs / 1_000L);
            return -1;
        }
    }

    private final FakeDecoder decoder = new FakeDecoder();
    private final DecoderInputWait wait = new DecoderInputWait(
            decoder, () -> decoder.nowMs, () -> decoder.tries < decoder.stopAfterTries);

    @Test public void aFreeBufferIsTakenAtOnce() throws IOException {
        assertEquals(BUFFER, wait.await());
        assertEquals(1, decoder.tries);
        assertEquals(1_000L, decoder.firstTimeoutUs);
    }

    @Test public void aFrameWaitsForABufferAndIsNotGivenUp() throws IOException {
        decoder.fullTries = 50;
        assertEquals(BUFFER, wait.await());
        assertEquals(51, decoder.tries);
    }

    @Test public void aDecoderThatTakesNothingForASecondIsStuck() {
        decoder.fullTries = Integer.MAX_VALUE;
        long startMs = decoder.nowMs;
        try {
            wait.await();
            fail("waited for ever");
        } catch (IOException e) {
            assertTrue(e.getMessage(), e.getMessage().contains("no input"));
        }
        long waitedMs = decoder.nowMs - startMs;
        assertTrue("" + waitedMs, waitedMs >= 1_000L && waitedMs <= 1_010L);
    }

    @Test public void stoppingThePlayerEndsTheWaitAtOnce() throws IOException {
        decoder.fullTries = Integer.MAX_VALUE;
        decoder.stopAfterTries = 4;
        assertEquals(DecoderInputWait.STOPPED, wait.await());
        assertEquals(4, decoder.tries);
    }
}
