package com.wbeam.stream;

import java.io.IOException;
import java.io.InputStream;

/**
 * What the computer sends: one HELLO, then frames, all numbers big-endian.
 *
 * <p>HELLO: magic "WBS1", version u8, flags u8, length u16, session id u64, width u16,
 * height u16, fps u16 and two spare bytes.
 *
 * <p>Frame: magic "WBTP", version u8, flags u8, seq u32, capture time u64, payload length u32,
 * then the payload.
 */
final class WbtpProtocol {
    static final int HELLO_HEADER_SIZE = 16;
    static final int FRAME_HEADER_SIZE = 22;
    private static final int HELLO_BUF_SIZE = 32; // headroom for future extensions
    private static final int HELLO_MAGIC = 0x57425331; // "WBS1"
    private static final int HELLO_VERSION = 2;
    private static final int FRAME_MAGIC = 0x57425450; // "WBTP"
    private static final int FRAME_FLAG_KEYFRAME = 0x02;

    private WbtpProtocol() {
    }

    static Hello readHello(InputStream input) throws IOException {
        byte[] helloBuf = new byte[HELLO_BUF_SIZE];
        WbtpFrameIo.readFully(input, helloBuf, HELLO_HEADER_SIZE);
        if (u32(helloBuf, 0) != HELLO_MAGIC) {
            throw new IOException("WBTP: bad stream hello magic");
        }
        int version = helloBuf[4] & 0xFF;
        if (version < HELLO_VERSION) {
            throw new IOException("WBTP: server hello version " + version + " < expected " + HELLO_VERSION);
        }
        int helloLen = u16(helloBuf, 6);
        if (helloLen < HELLO_HEADER_SIZE) {
            throw new IOException("WBTP: hello helloLen=" + helloLen + " < expected " + HELLO_HEADER_SIZE);
        }
        int extra = helloLen - HELLO_HEADER_SIZE;
        int kept = Math.min(extra, HELLO_BUF_SIZE - HELLO_HEADER_SIZE);
        WbtpFrameIo.readFully(input, helloBuf, HELLO_HEADER_SIZE, kept);
        WbtpFrameIo.skipFully(input, new byte[256], extra - kept);
        boolean geometry = kept >= 6;
        return new Hello(
                helloBuf[5] & 0xFF,
                ((long) u32(helloBuf, 8) << 32) | (u32(helloBuf, 12) & 0xFFFFFFFFL),
                geometry ? u16(helloBuf, 16) : 0,
                geometry ? u16(helloBuf, 18) : 0,
                geometry ? u16(helloBuf, 20) : 0);
    }

    /** Reads the next header into {@code hdrBuf}, looking for it when the stream is out of step. */
    static FrameHeader readFrameHeader(InputStream input, byte[] hdrBuf, int resyncScanLimit)
            throws IOException {
        WbtpFrameIo.readFully(input, hdrBuf, FRAME_HEADER_SIZE);
        int magic = u32(hdrBuf, 0);
        if (magic != FRAME_MAGIC
                && !WbtpFrameIo.tryResyncHeader(input, hdrBuf, FRAME_HEADER_SIZE, FRAME_MAGIC, resyncScanLimit)) {
            throw new IOException("WBTP: bad frame magic 0x" + Integer.toHexString(magic) + " – resync failed");
        }
        return new FrameHeader(
                (hdrBuf[5] & FRAME_FLAG_KEYFRAME) != 0,
                u32(hdrBuf, 6) & 0xFFFFFFFFL,
                u32(hdrBuf, 18));
    }

    private static int u16(byte[] data, int at) {
        return ((data[at] & 0xFF) << 8) | (data[at + 1] & 0xFF);
    }

    private static int u32(byte[] data, int at) {
        return (u16(data, at) << 16) | u16(data, at + 2);
    }

    static final class Hello {
        final int flags;
        final long sessionId;
        /** 0 when the HELLO named none. */
        final int width;
        final int height;
        final int fps;

        Hello(int flags, long sessionId, int width, int height, int fps) {
            this.flags = flags;
            this.sessionId = sessionId;
            this.width = width;
            this.height = height;
            this.fps = fps;
        }
    }

    static final class FrameHeader {
        final boolean frameIsKey;
        final long seqU32;
        final int payloadLen;

        FrameHeader(boolean frameIsKey, long seqU32, int payloadLen) {
            this.frameIsKey = frameIsKey;
            this.seqU32 = seqU32;
            this.payloadLen = payloadLen;
        }
    }
}
