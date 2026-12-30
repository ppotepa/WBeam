package com.wbeam.stream;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.util.Log;
import android.view.Surface;

import java.io.IOException;

final class DecoderSupport {
    private static final String TAG = "WBeamDecoder";

    private DecoderSupport() {}

    /**
     * Returns true if this device has a hardware or software decoder for given MIME type.
     */
    @SuppressWarnings("deprecation")
    static boolean codecSupported(String mimeType) {
        int count = MediaCodecList.getCodecCount();
        for (int i = 0; i < count; i++) {
            MediaCodecInfo info = MediaCodecList.getCodecInfoAt(i);
            if (info.isEncoder()) continue;
            for (String type : info.getSupportedTypes()) {
                if (type.equalsIgnoreCase(mimeType)) return true;
            }
        }
        return false;
    }

    /**
     * A started decoder that draws on the surface.
     *
     * @param lowLatency ask for the quickest way through the decoder; one that refuses is opened
     *                   again with the plain format
     */
    static MediaCodec open(
            String mimeType, int width, int height, Surface surface, boolean lowLatency)
            throws IOException, UnsupportedCodecException {
        MediaCodec codec = null;
        boolean started = false;
        try {
            if (lowLatency && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                codec = MediaCodec.createDecoderByType(mimeType);
                try {
                    start(codec, lowLatencyFormat(codec, mimeType, width, height), surface);
                    started = true;
                    return codec;
                } catch (RuntimeException refused) {
                    Log.w(TAG, "low latency refused, decoding the plain way: " + refused);
                    codec.release();
                    codec = null;
                }
            }
            codec = MediaCodec.createDecoderByType(mimeType);
            start(codec, MediaFormat.createVideoFormat(mimeType, width, height), surface);
            started = true;
            return codec;
        } catch (Exception e) {
            if (!sizeSupported(codec, mimeType, width, height)) {
                throw new UnsupportedCodecException(width + " × " + height);
            }
            throw new DecoderException("decoder init failed for " + mimeType, e);
        } finally {
            if (!started && codec != null) {
                codec.release();
            }
        }
    }

    private static void start(MediaCodec codec, MediaFormat format, Surface surface) {
        codec.configure(format, surface, null, 0);
        codec.start();
    }

    private static MediaFormat lowLatencyFormat(
            MediaCodec codec, String mimeType, int width, int height) {
        MediaFormat format = MediaFormat.createVideoFormat(mimeType, width, height);
        // Realtime, and as fast as the decoder can go instead of just fast enough for the rate.
        format.setInteger(MediaFormat.KEY_PRIORITY, 0);
        format.setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                && codec.getCodecInfo().getCapabilitiesForType(mimeType)
                        .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
        }
        return format;
    }

    /** False only when the device itself says that this size is too much for the decoder. */
    private static boolean sizeSupported(MediaCodec codec, String mimeType, int width, int height) {
        if (codec == null) return true;
        try {
            MediaCodecInfo.VideoCapabilities video = codec.getCodecInfo()
                    .getCapabilitiesForType(mimeType).getVideoCapabilities();
            return video == null || video.isSizeSupported(width, height);
        } catch (RuntimeException e) {
            return true;
        }
    }
}
