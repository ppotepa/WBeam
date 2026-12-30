package com.wbeam.stream;

import org.junit.Test;

import java.io.ByteArrayInputStream;
import java.nio.ByteBuffer;

import static org.junit.Assert.assertEquals;

public class WbtpProtocolTest {
    @Test public void reconnectUsesTheNewFrameRateWithTheNewGeometry() throws Exception {
        assertEquals(33_333L, hello(1280, 720, 30).frameDurationUs(16_666L));
        assertEquals(16_666L, hello(1920, 1080, 60).frameDurationUs(33_333L));
        assertEquals(40_000L, hello(1920, 1080, 0).frameDurationUs(40_000L));
    }

    private static WbtpProtocol.Hello hello(int width, int height, int fps) throws Exception {
        int magic = 0x57425331;
        byte[] bytes = ByteBuffer.allocate(24)
                .putInt(magic).put((byte) 2).put((byte) 0).putShort((short) 24).putLong(42L)
                .putShort((short) width).putShort((short) height).putShort((short) fps)
                .putShort((short) 0).array();
        return WbtpProtocol.readHello(new ByteArrayInputStream(bytes),
                new byte[WbtpProtocol.HELLO_BUF_SIZE], magic, (byte) 2, 16);
    }
}
