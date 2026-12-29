package com.wbeam.stream;

import org.junit.Test;

import java.io.BufferedInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.SocketTimeoutException;

import static org.junit.Assert.*;

public class WbtpFrameIoTest {
    /** Delivers the chunks one by one; null stands for a read timeout. */
    private static final class SlowSocket extends InputStream {
        private final byte[][] chunks;
        private int next;

        SlowSocket(byte[]... chunks) {
            this.chunks = chunks;
        }

        @Override public int read() {
            throw new AssertionError("the buffer reads arrays");
        }

        @Override public int read(byte[] target, int offset, int length) throws IOException {
            if (next == chunks.length) return -1;
            byte[] chunk = chunks[next++];
            if (chunk == null) throw new SocketTimeoutException();
            System.arraycopy(chunk, 0, target, offset, chunk.length);
            return chunk.length;
        }
    }

    @Test public void timeoutBetweenFramesLosesNoHeaderBytes() throws Exception {
        InputStream input = new BufferedInputStream(
                new SlowSocket(null, new byte[]{1, 2}, new byte[]{3, 4}), 1024);
        try {
            WbtpFrameIo.awaitByte(input);
            fail("expected the timeout");
        } catch (SocketTimeoutException stillScreen) {
            // the caller drains the decoder and waits again
        }
        WbtpFrameIo.awaitByte(input);
        byte[] header = new byte[4];
        WbtpFrameIo.readFully(input, header, 4);
        assertArrayEquals(new byte[]{1, 2, 3, 4}, header);
    }

    @Test public void endOfTheStreamCountsAsANormalClose() throws Exception {
        try {
            WbtpFrameIo.awaitByte(new BufferedInputStream(new SlowSocket(), 1024));
            fail("expected the end of the stream");
        } catch (IOException e) {
            assertTrue(H264TcpPlayer.isExpectedStreamClose(e));
        }
    }
}
