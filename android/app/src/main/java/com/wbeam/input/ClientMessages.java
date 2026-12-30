package com.wbeam.input;

import android.view.MotionEvent;

import java.nio.ByteBuffer;
import java.nio.charset.Charset;
import java.security.GeneralSecurityException;
import java.util.Arrays;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * Messages to the computer, see wire.rs there: type u8, length u16, payload. A touch message
 * carries the time and every finger that is on the glass at that moment, and a pen message the
 * whole state of the pen, so a merged one can't leave anything pressed.
 *
 * <p>Each is signed for one connection and one place in it. The key itself is never sent,
 * because another app could be answering on our port.
 */
final class ClientMessages {
    static final int TYPE_AUTH = 0;
    static final int TYPE_TOUCH = 1;
    static final int TYPE_CANCEL = 2;
    static final int TYPE_PEN = 3;
    static final int TYPE_KEY = 4;
    static final int TYPE_TEXT = 5;
    static final int TYPE_MOUSE = 6;
    static final int TYPE_CLIPBOARD = 7;
    static final int TYPE_VIEW = 8;
    static final int TYPE_SHOWN = 9;
    /** The version of the video connection that AUTH names. */
    private static final int VERSION = 3;

    /** Pen flags; none of them means that the pen left. */
    static final int PEN_NEAR = 1;
    static final int PEN_DOWN = 2;
    static final int PEN_ERASER = 4;
    static final int PEN_FIRST_BUTTON = 8;
    static final int PEN_SECOND_BUTTON = 16;

    static final int MAX_FINGERS = 10;
    /** The system took the fingers away, for a gesture of its own. That is no click. */
    static final byte[] CANCELLED = {TYPE_CANCEL, 0, 0};

    private static final int SIGNATURE_LENGTH = 16;
    private static final int PAYLOAD_AT = 3;
    private static final int HEADER_LENGTH = PAYLOAD_AT + 4;
    private static final int FINGER_LENGTH = 5;
    private static final int POSITION_MAX = 65_535;

    private ClientMessages() {
    }

    /** The message with its signature; {@code number} counts the messages of this connection. */
    static byte[] seal(String key, long sessionId, long number, byte[] message) throws GeneralSecurityException {
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(key.getBytes(Charset.forName("US-ASCII")), "HmacSHA256"));
        mac.update(ByteBuffer.allocate(16).putLong(sessionId).putLong(number).array());
        return ByteBuffer.allocate(message.length + SIGNATURE_LENGTH)
                .put(message)
                .put(mac.doFinal(message), 0, SIGNATURE_LENGTH)
                .array();
    }

    /** The first message of a connection; the computer sends no picture before it. */
    /** HMAC-SHA256(key, "computer" and the session), cut like a signature. */
    static byte[] computerProof(String key, long sessionId) throws GeneralSecurityException {
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(key.getBytes(Charset.forName("US-ASCII")), "HmacSHA256"));
        mac.update("computer".getBytes(Charset.forName("US-ASCII")));
        return Arrays.copyOf(
                mac.doFinal(ByteBuffer.allocate(8).putLong(sessionId).array()), SIGNATURE_LENGTH);
    }

    static byte[] auth() {
        return new byte[]{TYPE_AUTH, 0, 1, VERSION};
    }

    /** The pixels that this app can fill with the picture. */
    static byte[] view(int width, int height) {
        return ByteBuffer.allocate(PAYLOAD_AT + 4)
                .put((byte) TYPE_VIEW).putShort((short) 4)
                .putShort((short) width).putShort((short) height)
                .array();
    }

    /** The frame with this number went to the screen. */
    static byte[] shown(long seq) {
        return ByteBuffer.allocate(PAYLOAD_AT + 4)
                .put((byte) TYPE_SHOWN).putShort((short) 4)
                .putInt((int) seq)
                .array();
    }

    /** Positions as {@link #position}, pressure 0 to 65535, tilt in degrees. */
    static byte[] pen(long timeMs, int flags, int x, int y, int pressure, int tiltX, int tiltY) {
        return ByteBuffer.allocate(PAYLOAD_AT + 13)
                .put((byte) TYPE_PEN).putShort((short) 13)
                .putInt((int) timeMs).put((byte) flags)
                .putShort((short) x).putShort((short) y).putShort((short) pressure)
                .put((byte) tiltX).put((byte) tiltY)
                .array();
    }

    static byte[] clipboard(String text) {
        return utf8(TYPE_CLIPBOARD, text);
    }

    static byte[] text(String text) {
        return utf8(TYPE_TEXT, text);
    }

    private static byte[] utf8(int type, String text) {
        byte[] data = text.getBytes(Charset.forName("UTF-8"));
        return ByteBuffer.allocate(PAYLOAD_AT + data.length)
                .put((byte) type).putShort((short) data.length)
                .put(data)
                .array();
    }

    /** A key of the Linux input layer. */
    static byte[] key(int code, boolean down) {
        return ByteBuffer.allocate(PAYLOAD_AT + 3)
                .put((byte) TYPE_KEY).putShort((short) 3)
                .putShort((short) code).put((byte) (down ? 1 : 0))
                .array();
    }

    /** Buttons as MotionEvent has them; a wheel step is 120, down and right positive. */
    static byte[] mouse(int x, int y, int buttons, int wheelY, int wheelX) {
        return ByteBuffer.allocate(PAYLOAD_AT + 9)
                .put((byte) TYPE_MOUSE).putShort((short) 9)
                .putShort((short) x).putShort((short) y).put((byte) buttons)
                .putShort((short) wheelY).putShort((short) wheelX)
                .array();
    }

    static int mouseButtons(byte[] message) {
        return message[PAYLOAD_AT + 4];
    }

    private static boolean turnsWheel(byte[] message) {
        return (message[8] | message[9] | message[10] | message[11]) != 0;
    }

    /** What rests on the screen, to be sent again: the same now, without the wheel's steps. */
    static byte[] again(long timeMs, byte[] message) {
        if (message[0] != TYPE_MOUSE) {
            return at(timeMs, message);
        }
        byte[] out = message.clone();
        out[8] = out[9] = out[10] = out[11] = 0;
        return out;
    }

    static int penFlags(byte[] message) {
        return message[HEADER_LENGTH] & 0xFF;
    }

    static byte[] start(long timeMs, int fingers) {
        int payload = HEADER_LENGTH - PAYLOAD_AT + fingers * FINGER_LENGTH;
        byte[] out = new byte[PAYLOAD_AT + payload];
        out[0] = TYPE_TOUCH;
        out[2] = (byte) payload;
        return at(timeMs, out);
    }

    /** The same fingers at another time. The computer tells a tap from a press by it. */
    static byte[] at(long timeMs, byte[] message) {
        byte[] out = message.clone();
        ByteBuffer.wrap(out).putInt(PAYLOAD_AT, (int) timeMs);
        return out;
    }

    static void putFinger(byte[] message, int index, int id, int x, int y) {
        int at = HEADER_LENGTH + index * FINGER_LENGTH;
        message[at] = (byte) id;
        message[at + 1] = (byte) (x >> 8);
        message[at + 2] = (byte) x;
        message[at + 3] = (byte) (y >> 8);
        message[at + 4] = (byte) y;
    }

    /** A finger that slides off the picture stays at its edge. */
    static int position(float value, int size) {
        if (size <= 1) {
            return 0;
        }
        float part = Math.max(0f, Math.min(1f, value / (size - 1)));
        return Math.round(part * POSITION_MAX);
    }

    static boolean anyFinger(byte[] message) {
        return message[0] == TYPE_TOUCH && message.length > HEADER_LENGTH;
    }

    /**
     * True when the second message only moves what the first one has on the screen. A pen that
     * writes never just moves: each of its points is part of the line.
     */
    static boolean onlyMoved(byte[] before, byte[] after) {
        if (before[0] != after[0]) {
            return false;
        }
        if (before[0] == TYPE_MOUSE) {
            return mouseButtons(before) == mouseButtons(after) && !turnsWheel(before) && !turnsWheel(after);
        }
        if (before[0] == TYPE_PEN) {
            return penFlags(before) == penFlags(after) && (penFlags(after) & PEN_DOWN) == 0;
        }
        return before[0] == TYPE_TOUCH && sameFingers(before, after);
    }

    /** True when only the time and the positions differ. */
    static boolean sameFingers(byte[] a, byte[] b) {
        if (a.length != b.length || a[0] != b[0]) {
            return false;
        }
        for (int at = HEADER_LENGTH; at < a.length; at += FINGER_LENGTH) {
            if (a[at] != b[at]) {
                return false;
            }
        }
        return true;
    }
}
