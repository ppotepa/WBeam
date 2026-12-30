package com.wbeam.stream;

import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;

/**
 * Keeps the picture in its own proportions. The decoder stretches a frame over the whole
 * surface, so the surface itself takes the shape of the video and the rest stays black.
 *
 * <p>The parent's padding keeps the picture clear of camera cutouts and system bars; rounded
 * corners of the screen make it a little smaller, so that no corner of it is cut off.
 *
 * <p>Call it on the UI thread.
 */
final class VideoFrameFitter {
    /** A smaller difference in shape, in percent, is invisible; the picture then fills the screen. */
    private static final int IGNORED_DIFFERENCE_PERCENT = 1;

    /** Told the pixels that a picture of the best shape can fill now. */
    interface ViewSizeListener {
        void onViewSize(int width, int height);
    }

    private final View preview;
    private final ViewSizeListener viewSizeListener;
    private int videoWidth;
    private int videoHeight;
    /** Radius of each screen corner: top left, top right, bottom right, bottom left. */
    private int[] corners = new int[4];

    VideoFrameFitter(View preview, ViewSizeListener viewSizeListener) {
        this.preview = preview;
        this.viewSizeListener = viewSizeListener;
        ((View) preview.getParent()).addOnLayoutChangeListener(
                (v, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
                    if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
                        refit();
                    }
                });
    }

    void onVideoSize(int width, int height) {
        videoWidth = width;
        videoHeight = height;
        apply();
    }

    /** The parent's padding or the screen's corners changed. */
    void onSafeAreaChanged(int[] cornerRadii) {
        corners = cornerRadii.clone();
        refit();
    }

    private void refit() {
        // Layout parameters set during a layout pass would be lost.
        preview.post(this::apply);
    }

    private void apply() {
        View parent = (View) preview.getParent();
        if (parent == null) {
            return;
        }
        int[] padding = {parent.getPaddingLeft(), parent.getPaddingTop(),
                parent.getPaddingRight(), parent.getPaddingBottom()};
        int areaWidth = parent.getWidth() - padding[0] - padding[2];
        int areaHeight = parent.getHeight() - padding[1] - padding[3];
        if (areaWidth <= 0 || areaHeight <= 0) {
            return;
        }
        int[] view = fit(areaWidth, areaHeight, areaWidth, areaHeight, padding, corners);
        viewSizeListener.onViewSize(view[0], view[1]);

        int[] size = fit(areaWidth, areaHeight, videoWidth, videoHeight, padding, corners);
        int width = size[0] == areaWidth ? FrameLayout.LayoutParams.MATCH_PARENT : size[0];
        int height = size[1] == areaHeight ? FrameLayout.LayoutParams.MATCH_PARENT : size[1];
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) preview.getLayoutParams();
        if (params.width == width && params.height == height) {
            return;
        }
        params.width = width;
        params.height = height;
        params.gravity = Gravity.CENTER;
        preview.setLayoutParams(params);
    }

    /**
     * The largest {width, height} with the shape of the video that fits in the middle of the area
     * without a corner behind a rounded corner of the screen.
     *
     * @param padding the area's distance from the screen's left, top, right and bottom edge
     * @param corners radius of the top left, top right, bottom right and bottom left corner
     */
    static int[] fit(
            int areaWidth, int areaHeight, int videoWidth, int videoHeight, int[] padding, int[] corners) {
        int[] full = fit(areaWidth, areaHeight, videoWidth, videoHeight);
        if (clear(full[0], full[1], areaWidth, areaHeight, padding, corners)) {
            return full;
        }
        double fits = 0.0;
        double cut = 1.0;
        for (int i = 0; i < 20; i++) {
            double scale = (fits + cut) / 2;
            if (clear((int) (full[0] * scale), (int) (full[1] * scale), areaWidth, areaHeight, padding, corners)) {
                fits = scale;
            } else {
                cut = scale;
            }
        }
        return new int[]{(int) (full[0] * fits), (int) (full[1] * fits)};
    }

    /** True when no corner of a picture of this size is cut off. */
    private static boolean clear(
            int width, int height, int areaWidth, int areaHeight, int[] padding, int[] corners) {
        int gapX = (areaWidth - width) / 2;
        int gapY = (areaHeight - height) / 2;
        int left = padding[0] + gapX;
        int top = padding[1] + gapY;
        int right = padding[2] + areaWidth - width - gapX;
        int bottom = padding[3] + areaHeight - height - gapY;
        return clearCorner(left, top, corners[0]) && clearCorner(right, top, corners[1])
                && clearCorner(right, bottom, corners[2]) && clearCorner(left, bottom, corners[3]);
    }

    private static boolean clearCorner(int fromSide, int fromEnd, int radius) {
        long x = Math.max(0, radius - fromSide);
        long y = Math.max(0, radius - fromEnd);
        return x * x + y * y <= (long) radius * radius;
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
