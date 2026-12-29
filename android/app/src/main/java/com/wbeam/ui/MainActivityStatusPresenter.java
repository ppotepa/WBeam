package com.wbeam.ui;

public final class MainActivityStatusPresenter {
    public static final String DEFAULT_STATS_LINE =
            "fps in/out: - | drops: - | late: - | q(t/d/r): -/-/- | reconnects: -";

    private MainActivityStatusPresenter() {
    }

    public static String normalizeState(String state, String idleState) {
        return state == null ? idleState : state;
    }

    public static String normalizeInfo(String info) {
        return info == null ? "-" : info;
    }

    public static String normalizeStatsLine(String line) {
        return line == null || line.trim().isEmpty() ? DEFAULT_STATS_LINE : line;
    }

    public static String buildHostStatsLine(
            long frameIn,
            long frameOut,
            long drops,
            long reconnects,
            long bitrateBps,
            String lastError
    ) {
        String errCompact = compactError(lastError, 80);
        return "host in/out: " + frameIn + "/" + frameOut
                + " | drops: " + drops + " | reconnects: " + reconnects
                + " | bitrate: " + StatusTextFormatter.formatBitsPerSec(bitrateBps)
                + (errCompact.isEmpty() ? "" : " | last_error: " + errCompact);
    }

    private static String compactError(String text, int maxLen) {
        if (text == null || text.isEmpty()) {
            return "";
        }
        return text.length() > maxLen ? text.substring(0, maxLen) + "..." : text;
    }
}
