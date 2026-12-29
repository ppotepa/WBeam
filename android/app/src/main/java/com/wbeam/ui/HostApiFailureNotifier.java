package com.wbeam.ui;

import android.content.Context;
import android.widget.Toast;

import android.util.Log;

import com.wbeam.R;
import com.wbeam.startup.HostError;

@SuppressWarnings("java:S107")
public final class HostApiFailureNotifier {
    /** Start of the messages of HostApiClient for answers other than success. */
    private static final String HTTP_ERROR_PREFIX = "HTTP ";

    @FunctionalInterface
    public interface StatusSink {
        void onStatus(String state, String info, long bps);
    }

    @FunctionalInterface
    public interface LogSink {
        void onError(String line);
    }

    private HostApiFailureNotifier() {
    }

    public static void handle(
            Context context,
            String tag,
            String errorState,
            String prefix,
            boolean userAction,
            Exception e,
            StatusSink statusSink,
            LogSink liveLogSink
    ) {
        String reason = ErrorTextUtil.shortError(e);
        String line = prefix + ": " + reason;
        statusSink.onStatus(errorState, line, 0);
        liveLogSink.onError(line);
        Log.e(tag, line, e);
        if (userAction) {
            Toast.makeText(context, userMessage(context, e), Toast.LENGTH_LONG).show();
        }
    }

    private static String userMessage(Context context, Exception e) {
        String message = e.getMessage();
        if (message == null || !message.startsWith(HTTP_ERROR_PREFIX)) {
            return context.getString(R.string.api_no_answer);
        }
        String reason = HostError.readable(message.substring(message.indexOf(':') + 1));
        return reason == null || reason.isEmpty()
                ? context.getString(R.string.api_refused)
                : context.getString(R.string.api_refused_reason, reason);
    }
}
