package com.wbeam.startup;

import com.wbeam.R;

/**
 * Chooses what to tell the user while there is no picture: one title, one
 * sentence and at most one action.
 */
public final class ConnectionScreen {
    static final long NO_PICTURE_AFTER_MS = 15_000L;

    /** Texts are formatted with the app name (%1$s) and the detail (%2$s). */
    public enum Kind {
        HIDDEN(0, 0, false, false),
        LOOKING(R.string.screen_looking_title, R.string.screen_looking_text, true, false),
        NOT_FOUND(R.string.screen_not_found_title, R.string.screen_not_found_text, false, true),
        VERSIONS_DIFFER(R.string.screen_versions_title, R.string.screen_versions_text, false, false),
        /** By cable the computer cannot install the app, so the user is sent to get it. */
        VERSIONS_DIFFER_BY_CABLE(
                R.string.screen_versions_title, R.string.screen_versions_cable_text, false,
                R.string.screen_releases),
        IDLE(R.string.screen_idle_title, R.string.screen_idle_text, false, false),
        STARTING(R.string.screen_starting_title, R.string.screen_starting_text, true, false),
        RECONNECTING(R.string.screen_reconnecting_title, R.string.screen_reconnecting_text, true, false),
        NO_PICTURE(R.string.screen_no_picture_title, R.string.screen_no_picture_text, true, false),
        CODEC_UNSUPPORTED(R.string.screen_codec_title, R.string.screen_codec_text, false, false),
        SIZE_UNSUPPORTED(R.string.screen_size_title, R.string.screen_size_text, false, false),
        HOST_ERROR(R.string.screen_error_title, R.string.screen_error_text, false, false),
        HOST_ERROR_UNKNOWN(R.string.screen_error_title, R.string.screen_error_unknown_text, false, false),
        CABLE_WAITING(R.string.screen_cable_title, R.string.screen_cable_text, false, false),
        CABLE_PORT_BUSY(R.string.screen_cable_busy_title, R.string.screen_cable_busy_text, false, false),
        CABLE_BROKEN(R.string.screen_cable_broken_title, R.string.screen_cable_broken_text, false, false);

        public final int title;
        public final int text;
        /** Something is happening by itself, so waiting makes sense. */
        public final boolean busy;
        /** The label of the button, 0 without one. */
        public final int action;

        Kind(int title, int text, boolean busy, boolean canTryAgain) {
            this(title, text, busy, canTryAgain ? R.string.screen_try_again : 0);
        }

        Kind(int title, int text, boolean busy, int action) {
            this.title = title;
            this.text = text;
            this.busy = busy;
            this.action = action;
        }
    }

    @SuppressWarnings("java:S1104")
    public static final class Input {
        /** The computer has answered or failed to answer at least once. */
        public boolean polled;
        public boolean reachable;
        public boolean versionsDiffer;
        /** The session is that of a cable without USB debugging. */
        public boolean byCable;
        public String daemonState;
        /** From {@link HostErrorTracker}. */
        public String hostError;
        /** Null when unknown. */
        public String hostName;
        public LocalVideoState video;
        public long nowMs;
        /** What the cable without USB debugging has to say instead, or null. */
        public Kind cable;
    }

    public final Kind kind;
    public final String titleDetail;
    public final String textDetail;

    private ConnectionScreen(Kind kind, String titleDetail, String textDetail) {
        this.kind = kind;
        this.titleDetail = titleDetail;
        this.textDetail = textDetail;
    }

    public static ConnectionScreen resolve(Input in) {
        if (in.video.isShowing()) {
            return of(Kind.HIDDEN);
        }
        if (in.cable != null) {
            return of(in.cable);
        }
        if (in.video.isComputerUnknown()) {
            return of(Kind.NOT_FOUND);
        }
        if (!in.reachable) {
            return of(in.polled ? Kind.NOT_FOUND : Kind.LOOKING);
        }
        if (in.versionsDiffer) {
            return of(in.byCable ? Kind.VERSIONS_DIFFER_BY_CABLE : Kind.VERSIONS_DIFFER);
        }
        if (LocalVideoState.isActive(in.daemonState)) {
            return resolveActive(in);
        }
        if (in.hostError != null) {
            return in.hostError.isEmpty()
                    ? of(Kind.HOST_ERROR_UNKNOWN)
                    : new ConnectionScreen(Kind.HOST_ERROR, "", in.hostError);
        }
        return new ConnectionScreen(Kind.IDLE, in.hostName, "");
    }

    /**
     * True while a picture is shown or on its way. Nobody touches the device then, so without this
     * the screen would switch off; at any other time it may, also with the app still open.
     */
    public static boolean keepsScreenOn(Input in) {
        return in.video.isShowing()
                || in.reachable
                && LocalVideoState.isActive(in.daemonState)
                && in.video.getUnsupportedCodec() == null;
    }

    private static ConnectionScreen resolveActive(Input in) {
        String codec = in.video.getUnsupportedCodec();
        if (codec != null && !codec.startsWith("H.")) {
            return new ConnectionScreen(Kind.SIZE_UNSUPPORTED, codec, "");
        }
        if (codec != null) {
            return new ConnectionScreen(
                    Kind.CODEC_UNSUPPORTED, codec, "H.264".equals(codec) ? "H.265" : "H.264");
        }
        if (in.video.waitedForPictureMs(in.nowMs) >= NO_PICTURE_AFTER_MS) {
            return of(Kind.NO_PICTURE);
        }
        boolean hadPicture = in.video.wasShownBefore() || "RECONNECTING".equals(in.daemonState);
        return of(hadPicture ? Kind.RECONNECTING : Kind.STARTING);
    }

    private static ConnectionScreen of(Kind kind) {
        return new ConnectionScreen(kind, "", "");
    }
}
