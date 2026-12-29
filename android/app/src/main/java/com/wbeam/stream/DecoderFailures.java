package com.wbeam.stream;

/**
 * Tells a decoder that cannot play a stream, which reconnecting never fixes, from one that failed
 * once. One instance covers one player; the counting starts again with each run on the computer.
 */
final class DecoderFailures {
    private static final int GIVE_UP_AFTER = 3;

    private int inARow;
    private boolean shownPicture;

    synchronized void onNewRun() {
        inARow = 0;
        shownPicture = false;
    }

    synchronized void onPicture() {
        shownPicture = true;
    }

    /** What to give up on when it is time for that, else null. A lost connection does not count. */
    synchronized UnsupportedCodecException onConnectionFailed(
            Exception e, boolean hevc, int width, int height) {
        boolean decoder = e instanceof DecoderException || e instanceof IllegalStateException;
        if (shownPicture || !decoder || ++inARow < GIVE_UP_AFTER) {
            return null;
        }
        // Every device plays H.264 of some size, so there the size is what can be changed.
        return new UnsupportedCodecException(hevc ? "H.265" : width + " × " + height);
    }
}
