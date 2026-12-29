package com.wbeam.ui;

/**
 * What playback assumes about the stream. The computer chooses the stream; its size arrives
 * with the video and replaces the one here.
 */
public final class StreamConfigResolver {
    public static final int WIDTH = 1920;
    public static final int HEIGHT = 1080;
    public static final int FPS = 60;
    private static final int BITRATE_MBPS = 25;

    private StreamConfigResolver() {}

    public static final class Resolved {
        public final int width;
        public final int height;
        public final int fps;
        public final int bitrateMbps;

        public Resolved(int width, int height, int fps, int bitrateMbps) {
            this.width = width;
            this.height = height;
            this.fps = fps;
            this.bitrateMbps = bitrateMbps;
        }
    }

    public static Resolved resolve(boolean legacyAndroidDevice) {
        if (legacyAndroidDevice) {
            return new Resolved(640, 360, 24, 2);
        }
        return new Resolved(WIDTH, HEIGHT, FPS, BITRATE_MBPS);
    }
}
