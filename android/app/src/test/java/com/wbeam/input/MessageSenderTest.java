package com.wbeam.input;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertSame;
import static org.junit.Assert.assertTrue;

import android.view.MotionEvent;

import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.util.Arrays;

public class MessageSenderTest {
    private static final byte[] LIFTED = ClientMessages.start(7, 0);

    private final MessageSender sender =
            new MessageSender(new ByteArrayOutputStream(), "00112233445566778899aabbccddeeff", 1L);

    private void skipAuth() {
        assertArrayEquals(ClientMessages.auth(), sender.next());
    }

    @Test
    public void theConnectionStartsWithAuthThenTheSizeOfThePicture() {
        sender.view(2560, 1600);
        sender.view(2560, 1600);
        sender.view(0, 0);
        sender.offerTouch(LIFTED);
        skipAuth();
        assertArrayEquals(ClientMessages.view(2560, 1600), sender.next());
        assertSame(LIFTED, sender.next());
    }

    @Test
    public void shownFramesAreReportedAtMostTwentyTimesASecond() {
        skipAuth();
        int sent = 0;
        for (long ms = 0; ms < 1_000; ms += 5) {
            sender.shown(ms, 10_000 + ms);
            // Taken as soon as it is there, as the thread does.
            sender.offerTouch(LIFTED);
            while (sender.next() != LIFTED) {
                sent++;
            }
        }
        assertEquals(20, sent);
    }

    @Test
    public void onlyMovementsAreMerged() {
        skipAuth();
        byte[] down = ClientMessagesTest.one(0, 10);
        byte[] moved = ClientMessagesTest.one(0, 20);
        byte[] further = ClientMessagesTest.one(0, 25);
        byte[] again = ClientMessagesTest.one(0, 30);
        for (byte[] message : new byte[][]{down, moved, further, LIFTED, again, moved}) {
            assertTrue(sender.offerTouch(message));
        }
        // Where the finger went down decides what the touch is.
        for (byte[] message : new byte[][]{down, further, LIFTED, again, moved}) {
            assertSame(message, sender.next());
        }
    }

    @Test(timeout = 5_000)
    public void aRestingFingerIsRepeated() {
        skipAuth();
        byte[] down = ClientMessagesTest.one(0, 10);
        sender.offerTouch(down);
        assertSame(down, sender.next());
        for (int i = 0; i < 2; i++) {
            byte[] repeated = sender.next();
            assertTrue(ClientMessages.sameFingers(down, repeated));
            // With the time of now, so that a long press is seen as one.
            assertFalse(Arrays.equals(down, repeated));
        }
    }

    @Test(timeout = 5_000)
    public void aRestingFingerIsRepeatedWhileFramesAreReported() throws Exception {
        skipAuth();
        sender.offerTouch(ClientMessagesTest.one(0, 10));
        sender.next();
        boolean repeated = false;
        for (int i = 0; i < 8 && !repeated; i++) {
            Thread.sleep(60);
            sender.shown(i);
            repeated = ClientMessages.anyFinger(sender.next());
        }
        assertTrue(repeated);
    }

    @Test
    public void aStalledConnectionKeepsTheLastState() {
        for (int i = 0; i < 1_000; i++) {
            sender.offerTouch(ClientMessagesTest.one(i % 2, i));
        }
        sender.offerTouch(LIFTED);
        skipAuth();
        byte[] last = null;
        for (int i = 0; i < 1_000 && last != LIFTED; i++) {
            last = sender.next();
        }
        assertSame(LIFTED, last);
    }

    @Test
    public void aWithdrawnFingerCancelsInsteadOfClicking() {
        skipAuth();
        byte[] down = ClientMessagesTest.one(0, 10);
        byte[] palm = ClientMessages.start(6, 2);
        ClientMessages.putFinger(palm, 1, 1, 500, 500);
        byte[] palmGone = ClientMessagesTest.one(0, 10);
        sender.gesture(MotionEvent.ACTION_DOWN, 0, down);
        sender.gesture(MotionEvent.ACTION_POINTER_DOWN, 0, palm);
        sender.gesture(MotionEvent.ACTION_POINTER_UP, MotionEvent.FLAG_CANCELED, palmGone);
        // The other finger must not come back as a new touch, nor be lifted as a click.
        sender.gesture(MotionEvent.ACTION_MOVE, 0, palmGone);
        sender.gesture(MotionEvent.ACTION_UP, 0, LIFTED);
        byte[] next = ClientMessagesTest.one(0, 40);
        sender.gesture(MotionEvent.ACTION_DOWN, 0, next);
        for (byte[] message : new byte[][]{down, palm, ClientMessages.CANCELLED, next}) {
            assertSame(message, sender.next());
        }
    }

    @Test
    public void aClosedSenderTakesNothing() {
        sender.close();
        assertFalse(sender.offerTouch(LIFTED));
        assertNull(sender.next());
    }
}
