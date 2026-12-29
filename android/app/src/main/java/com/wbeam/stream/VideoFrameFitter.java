package com.wbeam.stream;

import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;

/**
 * Keeps the picture in its own proportions. The decoder stretches a frame over the whole
 * surface, so the surface itself takes the shape of the video and the rest stays black.
 * Call it on the UI thread.
 */
final class VideoFrameFitter {
    /** A smaller difference in shape, in percent, is invisible; the picture then fills the screen. */
    private static final int IGNORED_DIFFERENCE_PERCENT = 1;

    private final View preview;
    private int videoWidth;
    private int videoHeight;

    VideoFrameFitter(View preview) {
        this.preview = preview;
        ((View) preview.getParent()).addOnLayoutChangeListener(
                (v, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
                    if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
                        // Layout parameters set during a layout pass would be lost.
                        preview.post(this::apply);
                    }
                });
    }

    void onVideoSize(int width, int height) {
        videoWidth = width;
        videoHeight = height;
        apply();
    }

    private void apply() {
        View parent = (View) preview.getParent();
        if (parent == null || parent.getWidth() == 0 || parent.getHeight() == 0) {
            return;
        }
        int[] size = fit(parent.getWidth(), parent.getHeight(), videoWidth, videoHeight);
        int width = size[0] == parent.getWidth() ? FrameLayout.LayoutParams.MATCH_PARENT : size[0];
        int height = size[1] == parent.getHeight() ? FrameLayout.LayoutParams.MATCH_PARENT : size[1];
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) preview.getLayoutParams();
        if (params.width == width && params.height == height) {
            return;
        }
        params.width = width;
        params.height = height;
        params.gravity = Gravity.CENTER;
        preview.setLayoutParams(params);
    }

    /** The largest {width, height} with the shape of the video that fits on the screen. */
    static int[] fit(int screenWidth, int screenHeight, int videoWidth, int videoHeight) {
        if (videoWidth <= 0 || videoHeight <= 0) {
            return new int[]{screenWidth, screenHeight};
        }
        long wide = (long) screenWidth * videoHeight;
        long tall = (long) screenHeight * videoWidth;
        if (Math.abs(wide - tall) * 100 <= Math.max(wide, tall) * IGNORED_DIFFERENCE_PERCENT) {
            return new int[]{screenWidth, screenHeight};
        }
        return wide < tall
                ? new int[]{screenWidth, (int) (wide / videoWidth)}
                : new int[]{(int) (tall / videoHeight), screenHeight};
    }
}
