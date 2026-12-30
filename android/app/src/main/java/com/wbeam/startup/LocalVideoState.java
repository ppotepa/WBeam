package com.wbeam.startup;

import com.wbeam.stream.H264TcpPlayer;

/** What this device shows. The daemon's STREAMING only says that the computer is sending. */
public final class LocalVideoState {
    private static final String PLAYER_SHOWING = "streaming";
    private static final long NOT_WAITING = -1L;

    private boolean showing;
    private boolean shownBefore;
    private boolean computerUnknown;
    private String unsupportedCodec;
    private long waitingSinceMs = NOT_WAITING;

    public void onPlayerStatus(String state, String info) {
        showing = PLAYER_SHOWING.equals(state);
        if (showing) {
            shownBefore = true;
            computerUnknown = false;
            unsupportedCodec = null;
            waitingSinceMs = NOT_WAITING;
        } else if (H264TcpPlayer.STATE_UNKNOWN_COMPUTER.equals(state)) {
            computerUnknown = true;
        } else if (H264TcpPlayer.STATE_UNSUPPORTED_CODEC.equals(state)) {
            unsupportedCodec = info;
        }
    }

    public void onDaemonState(String daemonState, long nowMs) {
        if (!isActive(daemonState)) {
            reset();
        } else if (!"STREAMING".equals(daemonState)) {
            waitingSinceMs = NOT_WAITING;
        } else if (!showing && waitingSinceMs == NOT_WAITING) {
            waitingSinceMs = nowMs;
        }
    }

    /** A new run on the computer may send another codec or size, so it is tried again. */
    public void onNewRun() {
        computerUnknown = false;
        unsupportedCodec = null;
        waitingSinceMs = NOT_WAITING;
    }

    public void reset() {
        showing = false;
        shownBefore = false;
        computerUnknown = false;
        unsupportedCodec = null;
        waitingSinceMs = NOT_WAITING;
    }

    /** True while the current connection has a picture on this screen. */
    public boolean isShowing() {
        return showing;
    }

    /** True when this session has already had a picture on this screen. */
    public boolean wasShownBefore() {
        return shownBefore;
    }

    /** True after what answered on the stream port could not prove the key, until a picture. */
    boolean isComputerUnknown() {
        return computerUnknown;
    }

    /** The codec or the picture size that this device cannot play, or null. */
    public String getUnsupportedCodec() {
        return unsupportedCodec;
    }

    /** How long the computer has been sending without a picture on this screen. */
    public long waitedForPictureMs(long nowMs) {
        return showing || waitingSinceMs == NOT_WAITING ? 0L : Math.max(0L, nowMs - waitingSinceMs);
    }

    public static boolean isActive(String daemonState) {
        return "STARTING".equals(daemonState)
                || "STREAMING".equals(daemonState)
                || "RECONNECTING".equals(daemonState);
    }
}
