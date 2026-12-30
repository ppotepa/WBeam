package com.wbeam.stream;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class VideoFrameFitterTest {
    @Test
    public void aWiderPictureGetsBarsAboveAndBelow() {
        assertArrayEquals(new int[]{2560, 1440}, VideoFrameFitter.fit(2560, 1600, 1920, 1080));
    }

    @Test
    public void aTallerPictureGetsBarsAtTheSides() {
        assertArrayEquals(new int[]{1728, 1080}, VideoFrameFitter.fit(1920, 1080, 1280, 800));
    }

    @Test
    public void theSameShapeFillsTheScreen() {
        assertArrayEquals(new int[]{2560, 1600}, VideoFrameFitter.fit(2560, 1600, 1280, 800));
        assertArrayEquals(new int[]{1366, 768}, VideoFrameFitter.fit(1366, 768, 1920, 1080));
    }

    @Test
    public void anUnknownVideoSizeFillsTheScreen() {
        assertArrayEquals(new int[]{2560, 1600}, VideoFrameFitter.fit(2560, 1600, 0, 0));
    }

    private static final int[] NO_PADDING = new int[4];

    private static int[] corners(int radius) {
        return new int[]{radius, radius, radius, radius};
    }

    @Test public void thePictureKeepsItsCornersOnAScreenWithRoundedOnes() {
        int[] size = VideoFrameFitter.fit(2560, 1600, 2560, 1600, NO_PADDING, corners(60));
        // A corner of the picture has to lie on or inside the arc of the screen's corner.
        double fromSide = (2560 - size[0]) / 2;
        double fromEnd = (1600 - size[1]) / 2;
        assertTrue(Math.hypot(60 - fromSide, 60 - fromEnd) <= 60);
        // And no smaller than that needs.
        assertTrue(size[0] + " x " + size[1], size[0] >= 2500 && size[1] >= 1560);
        assertEquals(1.6, (double) size[0] / size[1], 0.01);
    }

    @Test public void blackBarsAlreadyKeepThePictureClearOfTheCorners() {
        int[] size = VideoFrameFitter.fit(2560, 1600, 1600, 1200, NO_PADDING, corners(60));
        assertArrayEquals(new int[]{2133, 1600}, size);
    }

    @Test public void theSpaceBesideACameraCutoutCountsForTheCorners() {
        // The camera took 100 pixels on the left, so only the right corners are in the way.
        int[] size = VideoFrameFitter.fit(2460, 1600, 2460, 1600, new int[]{100, 0, 0, 0},
                new int[]{60, 0, 0, 60});
        assertArrayEquals(new int[]{2460, 1600}, size);
    }
}
