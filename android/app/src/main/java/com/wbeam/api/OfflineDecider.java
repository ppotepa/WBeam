package com.wbeam.api;

/**
 * Decides when failed status polls mean that the computer is gone. One slow
 * answer on Wi-Fi must not take away a picture that is still moving.
 */
final class OfflineDecider {
    static final int MIN_FAILURES = 3;
    static final long MIN_PICTURE_SILENCE_MS = 5_000L;

    private int failures;

    void onStatusReceived() {
        failures = 0;
    }

    /**
     * @param reachable        whether the computer counted as reachable until now
     * @param pictureSilenceMs time since this device last showed a frame, Long.MAX_VALUE for never
     * @return true when the computer now counts as unreachable
     */
    boolean onStatusFailed(boolean reachable, long pictureSilenceMs) {
        failures++;
        return !reachable || (failures >= MIN_FAILURES && pictureSilenceMs >= MIN_PICTURE_SILENCE_MS);
    }

    boolean isFailing() {
        return failures > 0;
    }
}
