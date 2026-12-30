package com.wbeam.ui.state;

/** What the computer last said about itself. */
@SuppressWarnings("java:S1104")
public final class MainDaemonState {
    public boolean reachable = false;
    public String hostName = "-";
    public String service = "-";
    public String buildRevision = "-";
    public String state = "IDLE";
    public String lastError = "";
    public long runId = 0L;

    public void markDisconnected() {
        reachable = false;
        state = "DISCONNECTED";
    }
}
