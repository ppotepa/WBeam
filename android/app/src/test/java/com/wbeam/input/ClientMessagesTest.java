package com.wbeam.input;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class ClientMessagesTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";
    private static final long SESSION = 0x0102030405060708L;

    /** The signatures come from an independent HMAC implementation. */
    @Test
    public void authViewAndShownAreSignedAsTheComputerExpects() throws Exception {
        assertEquals("00000103dd709affc4f76c993695ebd17fe7962f",
                hex(ClientMessages.seal(KEY, SESSION, 0, ClientMessages.auth())));
        assertEquals("0800040a0006401ce14f7d1333c062e3bb5dc743c8c32e",
                hex(ClientMessages.seal(KEY, SESSION, 1, ClientMessages.view(2560, 1600))));
        assertEquals("090004010203047871ece83bf01aa33eeba9ed143f02c0",
                hex(ClientMessages.seal(KEY, SESSION, 2, ClientMessages.shown(0x01020304L))));
    }

    @Test
    public void thePenIsSignedAsTheComputerExpects() throws Exception {
        assertEquals("03000d0102030403112233445566e22d3beacd0e8a0734871295074255faabb2",
                hex(ClientMessages.seal(KEY, SESSION, 3,
                        ClientMessages.pen(0x01020304L, 3, 0x1122, 0x3344, 0x5566, -30, 45))));
    }

    @Test
    public void theMouseIsSignedAsTheComputerExpects() throws Exception {
        assertEquals("0600091122334405ff8800f0ad0bba7f901fef30936a41be79962ab4",
                hex(ClientMessages.seal(KEY, SESSION, 4,
                        ClientMessages.mouse(0x1122, 0x3344, 5, -120, 240))));
    }

    @Test
    public void aKeyIsSignedAsTheComputerExpects() throws Exception {
        assertEquals("040003001c014b196e31a6e75032320e1c874a100f6d", hex(ClientMessages.seal(KEY, SESSION, 5, ClientMessages.key(28, true))));
    }

    @Test
    public void typedTextIsSignedAsTheComputerExpects() throws Exception {
        assertEquals("05000a7a61c5bcc3b3c582c48787411702ffd4f9ccdb668f1621f321d3",
                hex(ClientMessages.seal(KEY, SESSION, 6, ClientMessages.text("za\u017c\u00f3\u0142\u0107"))));
    }

    @Test
    public void theClipboardIsSignedAsTheComputerExpects() throws Exception {
        assertEquals("0700075761794265616d8ef804663e38c2d0dcffe55c63c90e09",
                hex(ClientMessages.seal(KEY, SESSION, 7, ClientMessages.clipboard("WayBeam"))));
    }

    @Test
    public void theBytesAreThoseTheComputerExpects() throws Exception {
        // The same bytes are in the test of wire.rs.
        byte[] two = ClientMessages.start(0x70a0b0c0dL, 2);
        ClientMessages.putFinger(two, 0, 0, 0, 65_535);
        ClientMessages.putFinger(two, 1, 3, 258, 772);
        assertArrayEquals(new byte[]{1, 0, 14, 10, 11, 12, 13, 0, 0, 0, -1, -1, 3, 1, 2, 3, 4}, two);
        assertArrayEquals(new byte[]{1, 0, 4, 0, 0, 0, 9}, ClientMessages.start(9, 0));
        assertArrayEquals(new byte[]{1, 0, 4, 0, 0, 1, 0}, ClientMessages.at(256, ClientMessages.start(9, 0)));

        String key = "00112233445566778899aabbccddeeff";
        long session = 0x0102030405060708L;
        String body = "01000e0a0b0c0d" + "000000ffff" + "0301020304";
        assertEquals(body + "c2242a1278f298e67529a5b744e55a2d", hex(ClientMessages.seal(key, session, 0, two)));
        assertEquals(body + "497f9bb53456e47415c0265a8ccbb338", hex(ClientMessages.seal(key, session, 1, two)));
    }

    @Test
    public void positionsCoverThePictureAndStopAtItsEdge() {
        assertEquals(0, ClientMessages.position(0f, 2560));
        assertEquals(65_535, ClientMessages.position(2559f, 2560));
        assertEquals(0, ClientMessages.position(-40f, 2560));
        assertEquals(65_535, ClientMessages.position(9000f, 2560));
        assertEquals(0, ClientMessages.position(5f, 0));
    }

    @Test
    public void onlyMovementsOfTheSameFingersAreMerged() {
        assertTrue(ClientMessages.sameFingers(one(0, 1), one(0, 900)));
        assertFalse(ClientMessages.sameFingers(one(0, 1), one(1, 1)));
        assertFalse(ClientMessages.sameFingers(one(0, 1), ClientMessages.start(1, 0)));
        assertFalse(ClientMessages.sameFingers(ClientMessages.CANCELLED, ClientMessages.start(1, 0)));
        assertFalse(ClientMessages.anyFinger(ClientMessages.start(1, 0)));
        assertFalse(ClientMessages.anyFinger(ClientMessages.CANCELLED));
        assertTrue(ClientMessages.anyFinger(one(0, 1)));
    }

    private static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder();
        for (byte b : bytes) {
            out.append(String.format("%02x", b));
        }
        return out.toString();
    }

    static byte[] one(int id, int x) {
        byte[] message = ClientMessages.start(5, 1);
        ClientMessages.putFinger(message, 0, id, x, 0);
        return message;
    }
}
