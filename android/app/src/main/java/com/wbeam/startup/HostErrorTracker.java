package com.wbeam.startup;

/**
 * Decides whether the daemon's last_error still matters. The daemon keeps the
 * text after a normal stop, so an idle session alone does not mean a failure.
 */
public final class HostErrorTracker {
    private static final String IDLE = "IDLE";
    private static final String START_ABORTED = "stream start aborted";

    private String state;
    private String lastError = "";
    private String shown;

    /** @return null for no error, otherwise the text of {@link HostError#readable} */
    public String update(String nextState, String nextError) {
        String error = nextError == null ? "" : nextError.trim();
        if ("ERROR".equals(nextState)) {
            String readable = HostError.readable(error);
            shown = readable == null ? "" : readable;
        } else if (!IDLE.equals(nextState) || error.isEmpty()) {
            shown = null;
        } else if (error.startsWith(START_ABORTED)
                || "STARTING".equals(state)
                || (IDLE.equals(state) && !error.equals(lastError))) {
            shown = HostError.readable(error);
        } else if (!IDLE.equals(state) && !"ERROR".equals(state)) {
            shown = null; // stopped normally, or left over from before the app was opened
        }
        state = nextState;
        lastError = error;
        return shown;
    }

    public void reset() {
        state = null;
        lastError = "";
        shown = null;
    }
}
