package com.wbeam.ui;

import android.content.Context;

import com.wbeam.BuildConfig;

@SuppressWarnings("java:S107")
public final class MainSessionControlCoordinator {
    public interface StatusSink {
        void onStatus(String state, String info, long bps);
    }

    public interface LineLogger {
        void onLine(String level, String line);
    }

    private MainSessionControlCoordinator() {
    }

    @SuppressWarnings("java:S1450")
    public static final class ApiFailureInput {
        private Context context;
        private String tag;
        private String stateError;
        private String prefix;
        private boolean userAction;
        private Exception error;
        private StatusSink statusSink;
        private LineLogger lineLogger;

        public ApiFailureInput setContext(Context value) { context = value; return this; }
        public ApiFailureInput setTag(String value) { tag = value; return this; }
        public ApiFailureInput setStateError(String value) { stateError = value; return this; }
        public ApiFailureInput setPrefix(String value) { prefix = value; return this; }
        public ApiFailureInput setUserAction(boolean value) { userAction = value; return this; }
        public ApiFailureInput setError(Exception value) { error = value; return this; }
        public ApiFailureInput setStatusSink(StatusSink value) { statusSink = value; return this; }
        public ApiFailureInput setLineLogger(LineLogger value) { lineLogger = value; return this; }
    }

    public static void handleApiFailure(ApiFailureInput input) {
        LineLogger logger = input.lineLogger;
        HostApiFailureNotifier.handle(
                input.context,
                input.tag,
                input.stateError,
                input.prefix,
                input.userAction,
                input.error,
                input.statusSink::onStatus,
                line -> logger.onLine("E", line)
        );
    }

    public static boolean isBuildMismatch(
            boolean daemonReachable,
            boolean handshakeResolved,
            String daemonBuildRevision
    ) {
        return BuildRevisionGuard.isMismatch(
                daemonReachable,
                handshakeResolved,
                BuildConfig.WBEAM_API_IMPL,
                daemonBuildRevision,
                BuildConfig.WBEAM_BUILD_REV
        );
    }
}
