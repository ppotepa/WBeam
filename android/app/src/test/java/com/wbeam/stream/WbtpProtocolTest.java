package com.wbeam.stream;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import com.wbeam.api.AuxSink;

import org.junit.Test;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public class WbtpProtocolTest {
    private static final int KEYFRAME = 0x02;
    private static final int AUX = 0x08;

    private final ByteArrayOutputStream bytes = new ByteArrayOutputStream();
    private final DataOutputStream out = new DataOutputStream(bytes);
    private final List<String> received = new ArrayList<>();
    private final AuxSink sink = new AuxSink() {
        @Override public void onClipboard(String text) {
            received.add("clipboard " + text);
        }

        @Override public void onAudio(long timeMs, byte[] opusPacket) {
            received.add("audio " + timeMs + " " + Arrays.toString(opusPacket));
        }
    };

    private void hello(int version, int flags, int extra) throws IOException {
        hello(version, flags, extra, 2560, 1600, 60);
    }

    private void hello(int version, int flags, int extra, int width, int height, int fps) throws IOException {
        out.writeBytes("WBS1");
        out.writeByte(version);
        out.writeByte(flags);
        out.writeShort(16 + extra);
        out.writeLong(0x8102030405060708L);
        if (extra >= 8) {
            out.writeShort(width);
            out.writeShort(height);
            out.writeShort(fps);
            out.write(new byte[extra - 6]);
        }
    }

    private void frame(int flags, long seq, byte[] payload) throws IOException {
        out.writeBytes("WBTP");
        out.writeByte(1);
        out.writeByte(flags);
        out.writeInt((int) seq);
        out.writeLong(123L);
        out.writeInt(payload.length);
        out.write(payload);
    }

    private InputStream stream() {
        return new ByteArrayInputStream(bytes.toByteArray());
    }

    private WbtpProtocol.FrameHeader header(InputStream in) throws IOException {
        return WbtpProtocol.readFrameHeader(in, new byte[WbtpProtocol.FRAME_HEADER_SIZE], 1024);
    }

    @Test public void reconnectUsesTheNewFrameRateWithTheNewGeometry() throws IOException {
        hello(3, 0, 8, 1280, 720, 30);
        hello(3, 0, 8, 1920, 1080, 60);
        hello(3, 0, 8, 1920, 1080, 0);
        InputStream in = stream();
        assertEquals(30, WbtpProtocol.readHello(in).resolvedFps(60));
        assertEquals(60, WbtpProtocol.readHello(in).resolvedFps(30));
        assertEquals(25, WbtpProtocol.readHello(in).resolvedFps(25));
    }

    @Test public void theHelloSaysWhatIsComing() throws IOException {
        hello(3, 0x1D, 8);
        out.writeByte(77);
        InputStream in = stream();
        WbtpProtocol.Hello hello = WbtpProtocol.readHello(in);
        assertEquals(0x1D, hello.flags);
        assertEquals(0x8102030405060708L, hello.sessionId);
        assertEquals(2560, hello.width);
        assertEquals(1600, hello.height);
        assertEquals(60, hello.fps);
        assertEquals("nothing of the next frame is taken", 77, in.read());
    }

    @Test public void aLongerHelloIsReadToItsEnd() throws IOException {
        hello(3, 0, 300);
        out.writeByte(77);
        InputStream in = stream();
        assertEquals(2560, WbtpProtocol.readHello(in).width);
        assertEquals(77, in.read());
    }

    @Test public void aComputerWithAnOlderStreamIsRefused() throws IOException {
        hello(2, 0, 8);
        try {
            WbtpProtocol.readHello(stream());
            fail("version 2 accepted");
        } catch (IOException expected) {
            assertTrue(expected.getMessage(), expected.getMessage().contains("version 2"));
        }
    }

    @Test public void aFrameHeaderCarriesKindNumberAndLength() throws IOException {
        frame(KEYFRAME, 0xF0000001L, new byte[]{1, 2, 3});
        WbtpProtocol.FrameHeader header = header(stream());
        assertTrue(header.frameIsKey);
        assertFalse(header.aux);
        assertEquals(0xF0000001L, header.seqU32);
        assertEquals(3, header.payloadLen);
    }

    @Test public void theHeaderIsFoundAgainAfterGarbage() throws IOException {
        out.write(new byte[]{9, 9, 9, 9, 9});
        frame(0, 41, new byte[]{1});
        assertEquals(41, header(stream()).seqU32);
    }

    @Test public void clipboardAndSoundArriveBetweenThePictures() throws IOException {
        frame(AUX, 0, "\u0001za\u017c\u00f3\u0142\u0107".getBytes("UTF-8"));
        frame(AUX, 0, new byte[]{2, -1, 0, 0, 5, 10, 11, 12});
        frame(AUX, 0, new byte[]{99, 1, 2});
        frame(0, 7, new byte[]{1});
        InputStream in = stream();
        for (int i = 0; i < 3; i++) {
            WbtpProtocol.FrameHeader header = header(in);
            assertTrue(header.aux);
            WbtpProtocol.readAux(in, header.payloadLen, sink);
        }
        assertEquals(Arrays.asList("clipboard za\u017c\u00f3\u0142\u0107", "audio 4278190085 [10, 11, 12]"),
                received);
        assertEquals("the picture after them is whole", 7, header(in).seqU32);
    }

    @Test public void anAuxFrameThatIsTooLargeIsPassedOver() throws IOException {
        byte[] huge = new byte[2 * 1024 * 1024];
        huge[0] = 1;
        frame(AUX, 0, huge);
        frame(0, 7, new byte[]{1});
        InputStream in = stream();
        WbtpProtocol.readAux(in, header(in).payloadLen, sink);
        assertTrue(received.isEmpty());
        assertEquals(7, header(in).seqU32);
    }
}
