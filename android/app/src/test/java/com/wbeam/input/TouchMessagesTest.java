package com.wbeam.input;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class TouchMessagesTest {
    @Test
    public void theBytesAreThoseTheComputerExpects() throws Exception {
        // The same bytes are in the test of wire.rs.
        byte[] two = TouchMessages.start(0x70a0b0c0dL, 2);
        TouchMessages.putFinger(two, 0, 0, 0, 65_535);
        TouchMessages.putFinger(two, 1, 3, 258, 772);
        assertArrayEquals(new byte[]{1, 0, 14, 10, 11, 12, 13, 0, 0, 0, -1, -1, 3, 1, 2, 3, 4}, two);
        assertArrayEquals(new byte[]{1, 0, 4, 0, 0, 0, 9}, TouchMessages.start(9, 0));
        assertArrayEquals(new byte[]{1, 0, 4, 0, 0, 1, 0}, TouchMessages.at(256, TouchMessages.start(9, 0)));

        String key = "00112233445566778899aabbccddeeff";
        long session = 0x0102030405060708L;
        String body = "01000e0a0b0c0d" + "000000ffff" + "0301020304";
        assertEquals(body + "c2242a1278f298e67529a5b744e55a2d", hex(TouchMessages.seal(key, session, 0, two)));
        assertEquals(body + "497f9bb53456e47415c0265a8ccbb338", hex(TouchMessages.seal(key, session, 1, two)));
    }

    @Test
    public void positionsCoverThePictureAndStopAtItsEdge() {
        assertEquals(0, TouchMessages.position(0f, 2560));
        assertEquals(65_535, TouchMessages.position(2559f, 2560));
        assertEquals(0, TouchMessages.position(-40f, 2560));
        assertEquals(65_535, TouchMessages.position(9000f, 2560));
        assertEquals(0, TouchMessages.position(5f, 0));
    }

    @Test
    public void onlyMovementsOfTheSameFingersAreMerged() {
        assertTrue(TouchMessages.sameFingers(one(0, 1), one(0, 900)));
        assertFalse(TouchMessages.sameFingers(one(0, 1), one(1, 1)));
        assertFalse(TouchMessages.sameFingers(one(0, 1), TouchMessages.start(1, 0)));
        assertFalse(TouchMessages.sameFingers(TouchMessages.CANCELLED, TouchMessages.start(1, 0)));
        assertFalse(TouchMessages.anyFinger(TouchMessages.start(1, 0)));
        assertFalse(TouchMessages.anyFinger(TouchMessages.CANCELLED));
        assertTrue(TouchMessages.anyFinger(one(0, 1)));
    }

    private static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder();
        for (byte b : bytes) {
            out.append(String.format("%02x", b));
        }
        return out.toString();
    }

    static byte[] one(int id, int x) {
        byte[] message = TouchMessages.start(5, 1);
        TouchMessages.putFinger(message, 0, id, x, 0);
        return message;
    }
}
