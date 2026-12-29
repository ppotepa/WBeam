package com.wbeam.input;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertSame;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.util.Arrays;

public class TouchSenderTest {
    private static final byte[] LIFTED = TouchMessages.start(7, 0);

    private final TouchSender sender =
            new TouchSender(new ByteArrayOutputStream(), "00112233445566778899aabbccddeeff", 1L);

    @Test
    public void onlyMovementsAreMerged() {
        byte[] down = TouchMessagesTest.one(0, 10);
        byte[] moved = TouchMessagesTest.one(0, 20);
        byte[] further = TouchMessagesTest.one(0, 25);
        byte[] again = TouchMessagesTest.one(0, 30);
        for (byte[] message : new byte[][]{down, moved, further, LIFTED, again, moved}) {
            assertTrue(sender.offer(message));
        }
        // Where the finger went down decides what the touch is.
        for (byte[] message : new byte[][]{down, further, LIFTED, again, moved}) {
            assertSame(message, sender.next());
        }
    }

    @Test(timeout = 5_000)
    public void aRestingFingerIsRepeated() {
        byte[] down = TouchMessagesTest.one(0, 10);
        sender.offer(down);
        assertSame(down, sender.next());
        for (int i = 0; i < 2; i++) {
            byte[] repeated = sender.next();
            assertTrue(TouchMessages.sameFingers(down, repeated));
            // With the time of now, so that a long press is seen as one.
            assertFalse(Arrays.equals(down, repeated));
        }
    }

    @Test
    public void aStalledConnectionKeepsTheLastState() {
        for (int i = 0; i < 1_000; i++) {
            sender.offer(TouchMessagesTest.one(i % 2, i));
        }
        sender.offer(LIFTED);
        byte[] last = null;
        for (int i = 0; i < 1_000 && last != LIFTED; i++) {
            last = sender.next();
        }
        assertSame(LIFTED, last);
    }

    @Test
    public void aClosedSenderTakesNothing() {
        sender.close();
        assertFalse(sender.offer(LIFTED));
        assertNull(sender.next());
    }
}
