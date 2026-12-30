package com.wbeam.ui;

public final class BuildRevisionGuard {
    private BuildRevisionGuard() {
    }

    /** False while the computer is away or has not named its version yet. */
    public static boolean isMismatch(
            boolean daemonReachable,
            String daemonBuildRevision,
            String appBuildRevision
    ) {
        if (!daemonReachable) {
            return false;
        }
        String hostRev = normalizeRevision(daemonBuildRevision);
        String appRev = normalizeRevision(appBuildRevision);
        if (hostRev.isEmpty() || "-".equals(hostRev) || appRev.isEmpty()) {
            return false;
        }
        return !hostRev.equals(appRev);
    }

    private static String normalizeRevision(String revision) {
        return revision == null ? "" : revision.trim();
    }
}
