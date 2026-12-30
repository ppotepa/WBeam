package com.wbeam.stream;

import com.wbeam.api.AuxSink;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.Charset;
import java.security.MessageDigest;
import java.util.Arrays;

/**
 * What the computer sends: one HELLO, then frames, all numbers big-endian.
 *
 * <p>HELLO: magic "WBS1", version u8, flags u8, length u16, session id u64, width u16,
 * height u16, fps u16 and two spare bytes.
 *
 * <p>Frame: magic "WBTP", version u8, flags u8, seq u32, capture time u64, payload length u32,
 * then the payload. A frame with the AUX flag is no picture: its payload is a kind u8 and data,
 * its seq is 0 and it is not counted. After AUTH the first frame is the computer's proof.
 */
final class WbtpProtocol {
    static final int HELLO_HEADER_SIZE = 16;
    static final int FRAME_HEADER_SIZE = 22;
    private static final int HELLO_BUF_SIZE = 32; // headroom for future extensions
    private static final int HELLO_MAGIC = 0x57425331; // "WBS1"
    private static final int HELLO_VERSION = 3;
    private static final int FRAME_MAGIC = 0x57425450; // "WBTP"
    private static final int FRAME_FLAG_KEYFRAME = 0x02;
    private static final int FRAME_FLAG_AUX = 0x08;
    private static final int AUX_COMPUTER = 0;
    private static final int AUX_CLIPBOARD = 1;
    private static final int AUX_AUDIO = 2;
    /** Far more than a clipboard text or a sound packet; anything larger is passed over. */
    private static final int AUX_MAX_LENGTH = 1024 * 1024;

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

    /**
     * Reads the first frame after AUTH, which only a computer with the key can make: an AUX frame
     * of kind 0 with {@code proof}. Anything else comes from another program on the port.
     */
    static void readComputerProof(InputStream input, byte[] proof) throws IOException {
        byte[] header = new byte[FRAME_HEADER_SIZE];
        WbtpFrameIo.readFully(input, header, FRAME_HEADER_SIZE);
        boolean expected = u32(header, 0) == FRAME_MAGIC
                && (header[5] & FRAME_FLAG_AUX) != 0
                && u32(header, 18) == proof.length + 1;
        if (expected) {
            byte[] payload = new byte[proof.length + 1];
            WbtpFrameIo.readFully(input, payload, payload.length);
            expected = payload[0] == AUX_COMPUTER
                    && MessageDigest.isEqual(proof, Arrays.copyOfRange(payload, 1, payload.length));
        }
        if (!expected) {
            throw new UnknownComputerException();
        }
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
                (hdrBuf[5] & FRAME_FLAG_AUX) != 0,
                (hdrBuf[5] & FRAME_FLAG_KEYFRAME) != 0,
                u32(hdrBuf, 6) & 0xFFFFFFFFL,
                u32(hdrBuf, 18));
    }

    /** Reads the payload of an AUX frame and hands it on; an unknown kind is dropped. */
    static void readAux(InputStream input, int payloadLen, AuxSink sink) throws IOException {
        if (payloadLen > AUX_MAX_LENGTH) {
            WbtpFrameIo.skipFully(input, new byte[4096], payloadLen);
            return;
        }
        byte[] data = new byte[payloadLen];
        WbtpFrameIo.readFully(input, data, payloadLen);
        if (payloadLen >= 1 && data[0] == AUX_CLIPBOARD) {
            sink.onClipboard(new String(data, 1, payloadLen - 1, Charset.forName("UTF-8")));
        } else if (payloadLen > 5 && data[0] == AUX_AUDIO) {
            sink.onAudio(u32(data, 1) & 0xFFFFFFFFL, Arrays.copyOfRange(data, 5, payloadLen));
        }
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

        /** The host can select a different profile when the player reconnects. */
        int resolvedFps(int fallback) {
            return fps > 0 ? fps : fallback;
        }
    }

    static final class FrameHeader {
        final boolean aux;
        final boolean frameIsKey;
        final long seqU32;
        final int payloadLen;

        FrameHeader(boolean aux, boolean frameIsKey, long seqU32, int payloadLen) {
            this.aux = aux;
            this.frameIsKey = frameIsKey;
            this.seqU32 = seqU32;
            this.payloadLen = payloadLen;
        }
    }
}
