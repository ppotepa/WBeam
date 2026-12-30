package com.wbeam.stream;

import android.media.MediaCodec;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;

final class MediaCodecBridge {

    private MediaCodecBridge() {
    }

    static boolean queueNal(
            MediaCodec codec,
            int inputIndex,
            byte[] data,
            int size,
            long ptsUs
    ) {
        ByteBuffer inputBuffer = emptyInputBuffer(codec, inputIndex, size, ptsUs);
        if (inputBuffer == null) {
            return false;
        }
        inputBuffer.put(data, 0, size);
        codec.queueInputBuffer(inputIndex, 0, size, ptsUs, 0);
        return true;
    }

    /** Consumes no bytes of the input when it returns false. */
    static boolean queueNalFromStream(
            MediaCodec codec,
            int inputIndex,
            InputStream input,
            byte[] scratch,
            int size,
            long ptsUs
    ) throws IOException {
        ByteBuffer inputBuffer = emptyInputBuffer(codec, inputIndex, size, ptsUs);
        if (inputBuffer == null) {
            return false;
        }
        int remaining = size;
        while (remaining > 0) {
            int chunk = Math.min(remaining, scratch.length);
            int read = input.read(scratch, 0, chunk);
            if (read < 0) {
                throw new IOException("stream closed");
            }
            inputBuffer.put(scratch, 0, read);
            remaining -= read;
        }
        codec.queueInputBuffer(inputIndex, 0, size, ptsUs, 0);
        return true;
    }

    static boolean queueCodecConfig(MediaCodec codec, int inputIndex, byte[] data) {
        ByteBuffer inputBuffer = emptyInputBuffer(codec, inputIndex, data.length, 0);
        if (inputBuffer == null) {
            return false;
        }
        inputBuffer.put(data);
        codec.queueInputBuffer(inputIndex, 0, data.length, 0, MediaCodec.BUFFER_FLAG_CODEC_CONFIG);
        return true;
    }

    /** The buffer to fill, or null after giving it back because it cannot hold {@code size} bytes. */
    private static ByteBuffer emptyInputBuffer(MediaCodec codec, int inputIndex, int size, long ptsUs) {
        ByteBuffer inputBuffer = codec.getInputBuffer(inputIndex);
        if (inputBuffer != null) {
            inputBuffer.clear();
            if (size <= inputBuffer.remaining()) {
                return inputBuffer;
            }
        }
        codec.queueInputBuffer(inputIndex, 0, 0, ptsUs, 0);
        return null;
    }
}
