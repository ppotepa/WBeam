package com.wbeam.stream;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.os.Build;

final class DecoderSupport {
    private DecoderSupport() {}

    /**
     * Returns true if this device has a hardware or software decoder for given MIME type.
     * Uses legacy static MediaCodecList API so it works on API 16+.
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

    /** False only when the device itself says that this size is too much for the decoder. */
    static boolean sizeSupported(MediaCodec codec, String mimeType, int width, int height) {
        if (codec == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.LOLLIPOP) return true;
        try {
            MediaCodecInfo.VideoCapabilities video = codec.getCodecInfo()
                    .getCapabilitiesForType(mimeType).getVideoCapabilities();
            return video == null || video.isSizeSupported(width, height);
        } catch (RuntimeException e) {
            return true;
        }
    }
}

