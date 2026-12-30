package com.wbeam.input;

import android.view.InputDevice;
import android.view.MotionEvent;

import java.util.LinkedHashSet;
import java.util.Set;

/**
 * Turns what happens on the picture into messages, for one connection. Call on the UI thread.
 *
 * <p>A hand that holds a pen rests on the screen, so fingers count for nothing while the pen is
 * near and for a moment after.
 */
public final class PictureInput {
    static final long FINGERS_AFTER_PEN_MS = 500L;
    /** A pen that touches leaves the hovering state first; this long it may take to arrive. */
    static final long PEN_GONE_AFTER_MS = 100L;
    private static final int POSITION_MAX = 65_535;
    /** Characters in one message; a longer text is cut into several. */
    private static final int TEXT_PART = 4_000;
    private static final double MAX_TILT = Math.toRadians(89);
    private static final int WHEEL_STEP = 120;
    private static final int MOUSE_BUTTONS = MotionEvent.BUTTON_PRIMARY
            | MotionEvent.BUTTON_SECONDARY | MotionEvent.BUTTON_TERTIARY;

    private final MessageSender sender;
    private final Set<Integer> keysDown = new LinkedHashSet<>();
    private boolean fingersDown;
    /** This gesture of the fingers counts for nothing more, until a new one begins. */
    private boolean fingersWithdrawn;
    private boolean penNear;
    private boolean penDown;
    /** The computer has been told of a pen and not yet that it left. */
    private boolean penTold;
    private boolean penHasLeft;
    private long penLeftAtMs;
    private int penX;
    private int penY;
    private int mouseX;
    private int mouseY;
    private int mouseButtons;
    /** A click of a touchpad that names no button. */
    private boolean tap;
    /** The right button, where Android reports it as the Back key. */
    private boolean backButton;
    /** Parts of a wheel step that have not added up to a message. */
    private float wheelY;
    private float wheelX;
    /** The buttons the computer was last told about. */
    private int toldButtons;

    PictureInput(MessageSender sender) {
        this.sender = sender;
    }

    /** @return false for what is none of the computer's business, as the fingers of a screen reader */
    public boolean motion(MotionEvent event, int width, int height) {
        boolean taken = false;
        for (Motion motion : Motion.of(event)) {
            taken |= apply(motion, width, height);
        }
        return taken;
    }

    boolean apply(Motion motion, int width, int height) {
        if (isMouse(motion)) {
            mouse(motion, width, height);
            return true;
        }
        boolean hover = motion.action == MotionEvent.ACTION_HOVER_ENTER
                || motion.action == MotionEvent.ACTION_HOVER_MOVE
                || motion.action == MotionEvent.ACTION_HOVER_EXIT;
        boolean button = motion.action == MotionEvent.ACTION_BUTTON_PRESS
                || motion.action == MotionEvent.ACTION_BUTTON_RELEASE;
        boolean touch = !hover && !button && motion.action != MotionEvent.ACTION_SCROLL
                && motion.action != MotionEvent.ACTION_OUTSIDE;
        int pen = penPointer(motion);
        if (touch && motion.action == MotionEvent.ACTION_DOWN) {
            fingersWithdrawn = false;
        }
        if (pen >= 0 && (touch || hover || button)) {
            pen(motion, pen, hover, button, width, height);
        }
        if (touch) {
            fingers(motion, width, height);
        }
        return touch || pen >= 0;
    }

    /** The right button of a mouse that Android passes on as the Back key. */
    public void backButton(boolean down) {
        backButton = down;
        sendMouse(false);
    }

    /**
     * A key with its evdev code. The computer repeats a held key itself, so it is told only when
     * the key goes down and when it comes up.
     */
    public void key(int code, boolean down) {
        if (down ? keysDown.add(code) : keysDown.remove(code)) {
            sender.post(ClientMessages.key(code, down));
        }
    }

    /** Text from an on-screen keyboard. */
    void text(String text) {
        for (int from = 0; from < text.length(); ) {
            int to = Math.min(text.length(), from + TEXT_PART);
            if (to < text.length() && Character.isHighSurrogate(text.charAt(to - 1))) {
                to--;
            }
            sender.post(ClientMessages.text(text.substring(from, to)));
            from = to;
        }
    }

    /** Lets go of everything, when the app loses the focus. */
    public void releaseAll() {
        for (int code : keysDown) {
            sender.post(ClientMessages.key(code, false));
        }
        keysDown.clear();
        releasePointers();
    }

    /** Abandon a gesture when its view has moved or lost focus. Held keys are independent. */
    void cancelGesture() {
        if (fingersDown) {
            sender.cancelFingers();
            fingersDown = false;
        }
        releasePointers();
    }

    private void releasePointers() {
        if (fingersDown) {
            sender.offer(ClientMessages.CANCELLED);
            fingersDown = false;
        }
        fingersWithdrawn = true;
        mouseButtons = 0;
        tap = false;
        backButton = false;
        sendMouse(false);
        penNear = false;
        penDown = false;
        if (penTold) {
            sender.offer(leftMessage(nowMs()));
            penTold = false;
        }
    }

    private static boolean isMouse(Motion motion) {
        return motion.count > 0 && (motion.tool[0] == MotionEvent.TOOL_TYPE_MOUSE
                || (motion.source & InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE
                || (motion.source & InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD);
    }

    private void mouse(Motion motion, int width, int height) {
        int action = motion.action;
        // Leaving the picture changes nothing; it also comes before each press.
        if (action == MotionEvent.ACTION_HOVER_EXIT) {
            return;
        }
        if (action == MotionEvent.ACTION_DOWN) {
            tap = (motion.buttons & MOUSE_BUTTONS) == 0;
        } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            tap = false;
        }
        mouseButtons = action == MotionEvent.ACTION_CANCEL ? 0 : motion.buttons & MOUSE_BUTTONS;
        if (action == MotionEvent.ACTION_SCROLL) {
            wheelY -= motion.vscroll * WHEEL_STEP;
            wheelX += motion.hscroll * WHEEL_STEP;
        }
        int x = ClientMessages.position(motion.x[0], width);
        int y = ClientMessages.position(motion.y[0], height);
        boolean moved = x != mouseX || y != mouseY;
        mouseX = x;
        mouseY = y;
        sendMouse(moved);
    }

    private void sendMouse(boolean moved) {
        int buttons = mouseButtons
                | (tap ? MotionEvent.BUTTON_PRIMARY : 0)
                | (backButton ? MotionEvent.BUTTON_SECONDARY : 0);
        int stepsY = wholeSteps(wheelY);
        int stepsX = wholeSteps(wheelX);
        if (!moved && buttons == toldButtons && stepsY == 0 && stepsX == 0) {
            return;
        }
        wheelY -= stepsY;
        wheelX -= stepsX;
        toldButtons = buttons;
        sender.offer(ClientMessages.mouse(mouseX, mouseY, buttons, stepsY, stepsX));
    }

    private static int wholeSteps(float wheel) {
        return (int) Math.max(Short.MIN_VALUE, Math.min(Short.MAX_VALUE, wheel));
    }

    private void pen(Motion motion, int i, boolean hover, boolean button, int width, int height) {
        boolean lifted = (motion.action == MotionEvent.ACTION_UP
                || motion.action == MotionEvent.ACTION_POINTER_UP) && motion.actionIndex == i;
        if (motion.action == MotionEvent.ACTION_CANCEL
                || lifted && (motion.flags & MotionEvent.FLAG_CANCELED) != 0) {
            penGone(motion.timeMs, false);
            return;
        }
        if (motion.action == MotionEvent.ACTION_HOVER_EXIT) {
            penDown = false;
            penGone(motion.timeMs, true);
            return;
        }
        if (!button) {
            penDown = !hover && !lifted;
        }
        if (!penNear) {
            penNear = true;
            if (fingersDown) {
                sender.offer(ClientMessages.CANCELLED);
                fingersDown = false;
                fingersWithdrawn = true;
            }
        }
        penX = ClientMessages.position(motion.x[i], width);
        penY = ClientMessages.position(motion.y[i], height);
        int flags = ClientMessages.PEN_NEAR;
        if (penDown) {
            flags |= ClientMessages.PEN_DOWN;
        }
        if (motion.tool[i] == MotionEvent.TOOL_TYPE_ERASER) {
            flags |= ClientMessages.PEN_ERASER;
        }
        // Devices before Android 6 report the buttons of a pen as those of a mouse.
        if ((motion.buttons & (MotionEvent.BUTTON_STYLUS_PRIMARY | MotionEvent.BUTTON_SECONDARY)) != 0) {
            flags |= ClientMessages.PEN_FIRST_BUTTON;
        }
        if ((motion.buttons & (MotionEvent.BUTTON_STYLUS_SECONDARY | MotionEvent.BUTTON_TERTIARY)) != 0) {
            flags |= ClientMessages.PEN_SECOND_BUTTON;
        }
        double tilt = Math.max(0, Math.min(MAX_TILT, motion.tilt[i]));
        double direction = motion.orientation[i];
        sender.offer(ClientMessages.pen(motion.timeMs, flags, penX, penY,
                penDown ? Math.round(Math.max(0f, Math.min(1f, motion.pressure[i])) * POSITION_MAX) : 0,
                degrees(-Math.sin(direction) * Math.tan(tilt)),
                degrees(Math.cos(direction) * Math.tan(tilt))));
        penTold = true;
        if (lifted) {
            // A pen that can hover reports so at once, which takes this back.
            penNear = false;
            leftAt(motion.timeMs);
            sender.later(leftMessage(motion.timeMs), PEN_GONE_AFTER_MS);
        }
    }

    private void penGone(long timeMs, boolean mayComeBack) {
        if (penNear) {
            leftAt(timeMs);
        }
        penNear = false;
        penDown = false;
        if (mayComeBack) {
            sender.later(leftMessage(timeMs), PEN_GONE_AFTER_MS);
        } else if (penTold) {
            sender.offer(leftMessage(timeMs));
            penTold = false;
        }
    }

    private byte[] leftMessage(long timeMs) {
        return ClientMessages.pen(timeMs, 0, penX, penY, 0, 0, 0);
    }

    private void leftAt(long timeMs) {
        penHasLeft = true;
        penLeftAtMs = timeMs;
    }

    private void fingers(Motion motion, int width, int height) {
        int lifted = motion.action == MotionEvent.ACTION_UP
                || motion.action == MotionEvent.ACTION_POINTER_UP ? motion.actionIndex : -1;
        boolean any = false;
        int staying = 0;
        for (int i = 0; i < motion.count; i++) {
            if (isFinger(motion.tool[i])) {
                any = true;
                staying += i == lifted ? 0 : 1;
            }
        }
        if (!any) {
            return;
        }
        boolean penHolds = penNear || penHasLeft && motion.timeMs - penLeftAtMs < FINGERS_AFTER_PEN_MS;
        // A finger that Android withdraws, a palm for example, ends the whole gesture as
        // cancelled. A finger that is merely missing counts as lifted, which would click.
        boolean withdrawnNow = motion.action == MotionEvent.ACTION_CANCEL
                || lifted >= 0 && isFinger(motion.tool[lifted])
                && (motion.flags & MotionEvent.FLAG_CANCELED) != 0;
        if (penHolds || withdrawnNow) {
            if (fingersDown) {
                sender.offer(ClientMessages.CANCELLED);
                fingersDown = false;
            }
            fingersWithdrawn = true;
        }
        if (fingersWithdrawn) {
            return;
        }
        int count = Math.min(ClientMessages.MAX_FINGERS, staying);
        if (count == 0 && !fingersDown) {
            return;
        }
        byte[] message = ClientMessages.start(motion.timeMs, count);
        for (int i = 0, n = 0; i < motion.count && n < count; i++) {
            if (i != lifted && isFinger(motion.tool[i])) {
                ClientMessages.putFinger(message, n++, motion.id[i],
                        ClientMessages.position(motion.x[i], width),
                        ClientMessages.position(motion.y[i], height));
            }
        }
        sender.offer(message);
        fingersDown = count > 0;
    }

    private static boolean isFinger(int tool) {
        return tool == MotionEvent.TOOL_TYPE_FINGER || tool == MotionEvent.TOOL_TYPE_UNKNOWN;
    }

    private static int penPointer(Motion motion) {
        for (int i = 0; i < motion.count; i++) {
            if (motion.tool[i] == MotionEvent.TOOL_TYPE_STYLUS || motion.tool[i] == MotionEvent.TOOL_TYPE_ERASER) {
                return i;
            }
        }
        return -1;
    }

    /** The angle whose tangent this is, in degrees. */
    private static int degrees(double tangent) {
        return (int) Math.round(Math.toDegrees(Math.atan(tangent)));
    }

    /** The clock of {@link MotionEvent#getEventTime()}. */
    private static long nowMs() {
        return System.nanoTime() / 1_000_000L;
    }
}
