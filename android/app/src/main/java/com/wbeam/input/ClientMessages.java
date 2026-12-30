package com.wbeam.input;

import android.view.MotionEvent;

import java.nio.ByteBuffer;
import java.nio.charset.Charset;
import java.security.GeneralSecurityException;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * Messages to the computer, see wire.rs there: type u8, length u16, payload. A touch message
 * carries the time and every finger that is on the glass at that moment, so a merged one can't
 * leave a finger pressed.
 *
 * <p>Each is signed for one connection and one place in it. The key itself is never sent,
 * because another app could be answering on our port.
 */
final class ClientMessages {
    static final int TYPE_AUTH = 0;
    static final int TYPE_TOUCH = 1;
    static final int TYPE_CANCEL = 2;
    static final int TYPE_VIEW = 8;
    static final int TYPE_SHOWN = 9;
    /** The version of the video connection that AUTH names. */
    private static final int VERSION = 3;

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

    /** The fingers that stay down after this event, on a picture of the given size. */
    static byte[] fromEvent(MotionEvent event, int width, int height) {
        int action = event.getActionMasked();
        if (action == MotionEvent.ACTION_CANCEL) {
            return CANCELLED;
        }
        long time = event.getEventTime();
        if (action == MotionEvent.ACTION_UP) {
            return start(time, 0);
        }
        int lifted = action == MotionEvent.ACTION_POINTER_UP ? event.getActionIndex() : -1;
        int count = Math.min(MAX_FINGERS, event.getPointerCount() - (lifted < 0 ? 0 : 1));
        byte[] out = start(time, count);
        for (int i = 0, n = 0; i < event.getPointerCount() && n < count; i++) {
            if (i != lifted) {
                putFinger(out, n++, event.getPointerId(i),
                        position(event.getX(i), width), position(event.getY(i), height));
            }
        }
        return out;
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

    static boolean isTouch(byte[] message) {
        return message[0] == TYPE_TOUCH || message[0] == TYPE_CANCEL;
    }

    static boolean anyFinger(byte[] message) {
        return message[0] == TYPE_TOUCH && message.length > HEADER_LENGTH;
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
