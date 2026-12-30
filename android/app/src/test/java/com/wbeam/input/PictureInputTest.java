package com.wbeam.input;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertSame;

import android.view.MotionEvent;

import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;

public class PictureInputTest {
    /** With this size a position on the wire equals the pixel. */
    private static final int SIZE = 65_536;
    private static final int FINGER = MotionEvent.TOOL_TYPE_FINGER;
    private static final int STYLUS = MotionEvent.TOOL_TYPE_STYLUS;

    private final MessageSender sender =
            new MessageSender(new ByteArrayOutputStream(), "00112233445566778899aabbccddeeff", 1L);
    private final PictureInput input = sender.picture();

    @Before public void afterTheProofOfTheKey() {
        sender.next();
    }

    private static Motion motion(int action, long timeMs, float x, int... tools) {
        Motion motion = new Motion(action, 0, timeMs, tools.length);
        for (int i = 0; i < tools.length; i++) {
            motion.id[i] = i;
            motion.tool[i] = tools[i];
            motion.x[i] = x + i;
            motion.y[i] = 7;
            motion.pressure[i] = 0.5f;
        }
        return motion;
    }

    private static Motion lifting(int action, int index, long timeMs, int... tools) {
        Motion motion = new Motion(action, index, timeMs, tools.length);
        for (int i = 0; i < tools.length; i++) {
            motion.id[i] = i;
            motion.tool[i] = tools[i];
        }
        return motion;
    }

    private void apply(Motion motion) {
        input.apply(motion, SIZE, SIZE);
    }

    /** The queued messages in short: "touch 1" (fingers), "cancel", "pen 3 @10" (flags and x). */
    private List<String> sent() {
        List<String> out = new ArrayList<>();
        while (sender.waitingCount() > 0) {
            out.add(describe(sender.next()));
        }
        return out;
    }

    private static String describe(byte[] message) {
        switch (message[0]) {
            case ClientMessages.TYPE_TOUCH:
                return "touch " + (message.length - 7) / 5;
            case ClientMessages.TYPE_CANCEL:
                return "cancel";
            case ClientMessages.TYPE_MOUSE:
                ByteBuffer mouse = ByteBuffer.wrap(message, 3, 9);
                int x = mouse.getShort() & 0xFFFF;
                mouse.getShort();
                return "mouse @" + x + " b" + mouse.get() + " w" + mouse.getShort() + "," + mouse.getShort();
            case ClientMessages.TYPE_KEY:
                return "key " + message[4] + (message[5] == 1 ? " down" : " up");
            case ClientMessages.TYPE_PEN:
                return "pen " + message[7] + " @" + (((message[8] & 0xFF) << 8) | (message[9] & 0xFF));
            default:
                return "type " + message[0];
        }
    }

    @Test public void everyPointOfALineArrivesInOrder() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, STYLUS));
        for (int x = 11; x <= 14; x++) {
            apply(motion(MotionEvent.ACTION_MOVE, x, x, STYLUS));
        }
        assertEquals("[pen 3 @10, pen 3 @11, pen 3 @12, pen 3 @13, pen 3 @14]", sent().toString());
    }

    @Test public void aRestingHandCountsForNothingWhileThePenIsNearAndAMomentAfter() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 100, FINGER));
        apply(motion(MotionEvent.ACTION_HOVER_ENTER, 10, 20, STYLUS));
        apply(motion(MotionEvent.ACTION_MOVE, 20, 101, FINGER));
        assertEquals("[touch 1, cancel, pen 1 @20]", sent().toString());
        apply(motion(MotionEvent.ACTION_HOVER_EXIT, 30, 20, STYLUS));
        // The finger is still down, and another gesture begins right after the pen left.
        apply(motion(MotionEvent.ACTION_UP, 40, 101, FINGER));
        apply(motion(MotionEvent.ACTION_DOWN, 200, 102, FINGER));
        apply(motion(MotionEvent.ACTION_UP, 210, 102, FINGER));
        assertEquals("[]", sent().toString());
        apply(motion(MotionEvent.ACTION_DOWN, 30 + PictureInput.FINGERS_AFTER_PEN_MS, 103, FINGER));
        apply(motion(MotionEvent.ACTION_UP, 600, 103, FINGER));
        assertEquals("[touch 1, touch 0]", sent().toString());
    }

    @Test public void aPalmInTheSameGestureAsThePenIsNeverATouch() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 100, FINGER));
        apply(lifting(MotionEvent.ACTION_POINTER_DOWN, 1, 10, FINGER, STYLUS));
        apply(lifting(MotionEvent.ACTION_POINTER_UP, 0, 20, FINGER, STYLUS));
        apply(motion(MotionEvent.ACTION_UP, 30, 1, STYLUS));
        assertEquals("[touch 1, cancel, pen 3 @0, pen 3 @0, pen 1 @1]", sent().toString());
    }

    @Test(timeout = 5_000) public void aPenThatTouchesAfterHoveringDoesNotLeaveInBetween()
            throws InterruptedException {
        apply(motion(MotionEvent.ACTION_HOVER_MOVE, 0, 10, STYLUS));
        apply(motion(MotionEvent.ACTION_HOVER_EXIT, 5, 10, STYLUS));
        apply(motion(MotionEvent.ACTION_DOWN, 5, 10, STYLUS));
        Thread.sleep(PictureInput.PEN_GONE_AFTER_MS + 50);
        assertEquals("[pen 1 @10, pen 3 @10]", sent().toString());
    }

    @Test(timeout = 5_000) public void aPenThatCannotHoverLeavesAfterItWasLifted() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, STYLUS));
        apply(motion(MotionEvent.ACTION_UP, 5, 11, STYLUS));
        assertEquals("[pen 3 @10, pen 1 @11]", sent().toString());
        assertEquals("pen 0 @11", describe(sender.next()));
    }

    @Test public void tiltEraserAndButtonsAreSent() {
        float[][] pens = {{0f, 0f}, {(float) Math.PI / 2, 0f}};
        for (float[] pen : pens) {
            Motion down = motion(MotionEvent.ACTION_DOWN, 0, 1, STYLUS);
            down.orientation[0] = pen[0];
            down.tilt[0] = (float) Math.toRadians(30);
            apply(down);
        }
        Motion eraser = motion(MotionEvent.ACTION_HOVER_MOVE, 0, 1, MotionEvent.TOOL_TYPE_ERASER);
        eraser.buttons = MotionEvent.BUTTON_STYLUS_SECONDARY;
        apply(eraser);
        byte[] away = sender.next();
        byte[] right = sender.next();
        // Pointing away, so the end leans towards the user; pointing right, it leans left.
        assertArrayEquals(new byte[]{0, 30}, new byte[]{away[14], away[15]});
        assertArrayEquals(new byte[]{-30, 0}, new byte[]{right[14], right[15]});
        assertEquals(1 | 4 | 16, sender.next()[7]);
    }

    @Test public void aWithdrawnFingerCancelsInsteadOfClicking() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, FINGER));
        apply(lifting(MotionEvent.ACTION_POINTER_DOWN, 1, 5, FINGER, FINGER));
        Motion palm = lifting(MotionEvent.ACTION_POINTER_UP, 1, 6, FINGER, FINGER);
        palm.flags = MotionEvent.FLAG_CANCELED;
        apply(palm);
        // The other finger must not come back as a new touch, nor be lifted as a click.
        apply(motion(MotionEvent.ACTION_MOVE, 7, 20, FINGER));
        apply(motion(MotionEvent.ACTION_UP, 8, 20, FINGER));
        apply(motion(MotionEvent.ACTION_DOWN, 20, 40, FINGER));
        assertEquals("[touch 1, touch 2, cancel, touch 1]", sent().toString());
    }

    private static Motion mouse(int action, float x, int buttons) {
        Motion motion = motion(action, 0, x, MotionEvent.TOOL_TYPE_MOUSE);
        motion.buttons = buttons;
        return motion;
    }

    @Test public void theMousePointsClicksAndKeepsEveryClick() {
        apply(mouse(MotionEvent.ACTION_HOVER_MOVE, 10, 0));
        apply(mouse(MotionEvent.ACTION_HOVER_MOVE, 11, 0));
        apply(mouse(MotionEvent.ACTION_HOVER_MOVE, 12, 0));
        apply(mouse(MotionEvent.ACTION_HOVER_EXIT, 12, 0));
        apply(mouse(MotionEvent.ACTION_DOWN, 12, MotionEvent.BUTTON_SECONDARY));
        apply(mouse(MotionEvent.ACTION_BUTTON_PRESS, 12, MotionEvent.BUTTON_SECONDARY));
        apply(mouse(MotionEvent.ACTION_UP, 12, 0));
        apply(mouse(MotionEvent.ACTION_DOWN, 12, MotionEvent.BUTTON_TERTIARY));
        apply(mouse(MotionEvent.ACTION_UP, 12, 0));
        // Movements may be merged, so the first and the last of them arrive.
        assertEquals("[mouse @10 b0 w0,0, mouse @12 b0 w0,0, mouse @12 b2 w0,0, "
                + "mouse @12 b0 w0,0, mouse @12 b4 w0,0, mouse @12 b0 w0,0]", sent().toString());
    }

    @Test public void partsOfAWheelStepAddUp() {
        Motion down = mouse(MotionEvent.ACTION_SCROLL, 0, 0);
        down.vscroll = -0.004f;
        for (int i = 0; i < 5; i++) {
            apply(down);
        }
        Motion rightAndUp = mouse(MotionEvent.ACTION_SCROLL, 0, 0);
        rightAndUp.vscroll = 2f;
        rightAndUp.hscroll = 0.5f;
        apply(rightAndUp);
        // The first message says where the pointer is. 5 times 0.48 is 2.4: two units are sent.
        assertEquals("[mouse @0 b0 w0,0, mouse @0 b0 w1,0, mouse @0 b0 w1,0, mouse @0 b0 w-239,60]",
                sent().toString());
    }

    @Test public void aRightButtonThatArrivesAsBackIsARightClick() {
        apply(mouse(MotionEvent.ACTION_HOVER_MOVE, 30, 0));
        input.backButton(true);
        input.backButton(false);
        assertEquals("[mouse @30 b0 w0,0, mouse @30 b2 w0,0, mouse @30 b0 w0,0]", sent().toString());
    }

    @Test public void losingTheFocusLetsGoOfTheMouseButton() {
        apply(mouse(MotionEvent.ACTION_DOWN, 5, MotionEvent.BUTTON_PRIMARY));
        input.releaseAll();
        assertEquals("[mouse @5 b1 w0,0, mouse @5 b0 w0,0]", sent().toString());
    }

    @Test public void aHeldKeyIsSentOnceAndReleasedWithTheFocus() {
        input.key(29, true);
        input.key(46, true);
        // The device repeats a held key; the computer does that by itself.
        input.key(46, true);
        input.key(46, false);
        input.key(46, false);
        input.releaseAll();
        assertEquals("[key 29 down, key 46 down, key 46 up, key 29 up]", sent().toString());
    }

    @Test public void losingFocusDropsPendingMovesAndStopsRepeatingTheFinger() {
        TouchGesture gesture = new TouchGesture();
        gesture.begin(input, 1, 0);
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, FINGER));
        assertEquals("[touch 1]", sent().toString());
        apply(motion(MotionEvent.ACTION_MOVE, 1, 20, FINGER));
        input.key(29, true);
        gesture.cancel();
        gesture.cancel();
        assertNull(gesture.targetFor(1, 0));
        apply(motion(MotionEvent.ACTION_MOVE, 2, 30, FINGER));
        assertEquals("[key 29 down, cancel]", sent().toString());
        gesture.begin(input, 1, 0);
        apply(motion(MotionEvent.ACTION_DOWN, 3, 40, FINGER));
        assertEquals("[touch 1]", sent().toString());
    }

    @Test public void halfTurnOrDisplayReplacementRequiresANewDown() {
        TouchGesture gesture = new TouchGesture();
        gesture.begin(input, 1, 1);
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, FINGER));
        gesture.displayRemoved(2);
        assertSame(input, gesture.targetFor(1, 1));
        assertNull(gesture.targetFor(1, 3));
        assertNull(gesture.targetFor(1, 1));
        assertEquals("[cancel]", sent().toString());
        gesture.begin(input, 1, 3);
        apply(motion(MotionEvent.ACTION_DOWN, 1, 10, FINGER));
        assertNull(gesture.targetFor(2, 3));
        assertEquals("[cancel]", sent().toString());
        gesture.begin(input, 1, 3);
        apply(motion(MotionEvent.ACTION_DOWN, 2, 10, FINGER));
        gesture.displayRemoved(1);
        assertNull(gesture.targetFor(1, 3));
        assertEquals("[cancel]", sent().toString());
    }

    @Test public void focusLossAfterNormalLiftPreservesTheTap() {
        TouchGesture gesture = new TouchGesture();
        gesture.begin(input, 1, 0);
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, FINGER));
        apply(motion(MotionEvent.ACTION_UP, 1, 10, FINGER));
        gesture.finish();
        gesture.cancel();
        assertEquals("[touch 1, touch 0]", sent().toString());
    }

    @Test public void losingTheFocusLetsGoOfFingersAndPen() {
        apply(motion(MotionEvent.ACTION_DOWN, 0, 10, STYLUS));
        input.releaseAll();
        apply(motion(MotionEvent.ACTION_DOWN, 1_000, 30, FINGER));
        input.releaseAll();
        apply(motion(MotionEvent.ACTION_MOVE, 1_010, 31, FINGER));
        assertEquals("[pen 3 @10, pen 0 @10, touch 1, cancel]", sent().toString());
    }
}
