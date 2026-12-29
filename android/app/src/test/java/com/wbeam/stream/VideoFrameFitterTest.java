package com.wbeam.stream;

import static org.junit.Assert.assertArrayEquals;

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
}
