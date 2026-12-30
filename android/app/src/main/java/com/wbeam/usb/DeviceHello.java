package com.wbeam.usb;

import android.content.Context;
import android.graphics.Point;
import android.hardware.display.DisplayManager;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.os.Build;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;
import android.view.Surface;

import com.wbeam.BuildConfig;

import org.json.JSONException;
import org.json.JSONObject;

/**
 * What the computer is told about this device. Over adb it asks the device itself, so the values
 * are the same as those: the screen as built, in its own orientation, and what the decoders take.
 */
final class DeviceHello {
    private static final String TAG = "WBeamCable";
    private static final int BLOCK = 16;

    private DeviceHello() {
    }

    static JSONObject of(Context context) throws JSONException {
        Point size = screenSize(context);
        JSONObject hello = new JSONObject()
                .put("hello", 1)
                .put("serial", InstallationId.read(context.getNoBackupFilesDir()))
                .put("name", Build.MANUFACTURER + " " + Build.MODEL)
                .put("sdk", Build.VERSION.SDK_INT)
                .put("width", size.x)
                .put("height", size.y)
                .put("density", Build.VERSION.SDK_INT >= Build.VERSION_CODES.N
                        ? DisplayMetrics.DENSITY_DEVICE_STABLE
                        : context.getResources().getDisplayMetrics().densityDpi)
                .put("version", BuildConfig.WBEAM_BUILD_REV);
        // A key with no value is left out: there is no such decoder.
        hello.put("h264", decoder("video/avc"));
        hello.put("h265", decoder("video/hevc"));
        return hello;
    }

    @SuppressWarnings("deprecation")
    private static Point screenSize(Context context) {
        DisplayManager displays = (DisplayManager) context.getSystemService(Context.DISPLAY_SERVICE);
        Display display = displays.getDisplay(Display.DEFAULT_DISPLAY);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Display.Mode mode = display.getMode();
            return new Point(mode.getPhysicalWidth(), mode.getPhysicalHeight());
        }
        Point size = new Point();
        display.getRealSize(size);
        boolean turned = display.getRotation() == Surface.ROTATION_90
                || display.getRotation() == Surface.ROTATION_270;
        return turned ? new Point(size.y, size.x) : size;
    }

    /** The limit of the decoder that Android hands out for {@code type}, null without one. */
    private static JSONObject decoder(String type) throws JSONException {
        try {
            for (MediaCodecInfo info : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
                if (info.isEncoder() || info.getName().endsWith(".secure")) {
                    continue;
                }
                for (String supported : info.getSupportedTypes()) {
                    if (supported.equalsIgnoreCase(type)) {
                        return limit(info.getCapabilitiesForType(supported).getVideoCapabilities());
                    }
                }
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "the decoder of " + type + " does not say what it takes: " + e);
        }
        return null;
    }

    private static JSONObject limit(MediaCodecInfo.VideoCapabilities video) throws JSONException {
        int widest = video.getSupportedWidths().getUpper();
        widest -= widest % video.getWidthAlignment();
        // Lower than the highest when the number of blocks is what limits.
        int high = video.getSupportedHeightsFor(widest).getUpper();
        int turnedWidth = high - high % video.getWidthAlignment();
        return new JSONObject()
                .put("width", video.getSupportedWidths().getUpper())
                .put("height", video.getSupportedHeights().getUpper())
                .put("block_w", BLOCK)
                .put("block_h", BLOCK)
                .put("blocks", (long) ((widest + BLOCK - 1) / BLOCK) * ((high + BLOCK - 1) / BLOCK))
                .put("turns", video.isSizeSupported(turnedWidth, widest - widest % video.getHeightAlignment()));
    }
}
