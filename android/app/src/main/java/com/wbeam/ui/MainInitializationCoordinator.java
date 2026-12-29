package com.wbeam.ui;

import android.util.Log;
import android.widget.TextView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.BuildConfig;
import com.wbeam.R;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.StatusPoller;
import com.wbeam.startup.StartupBuildVersionPresenter;
import com.wbeam.stream.DecoderCapabilityInspector;
import com.wbeam.ui.state.MainUiState;

@SuppressWarnings("java:S107")
public final class MainInitializationCoordinator {
    public interface UiTask {
        void run();
    }

    public static final class UiBindingsConfig {
        private String logTag;
        private AppCompatActivity activity;
        private UiTask bindViewsTask;
        private UiTask setupSurfaceCallbacksTask;

        public UiBindingsConfig setLogTag(String logTag) {
            this.logTag = logTag;
            return this;
        }

        public UiBindingsConfig setActivity(AppCompatActivity activity) {
            this.activity = activity;
            return this;
        }

        public UiBindingsConfig setBindViewsTask(UiTask bindViewsTask) {
            this.bindViewsTask = bindViewsTask;
            return this;
        }

        public UiBindingsConfig setSetupSurfaceCallbacksTask(UiTask setupSurfaceCallbacksTask) {
            this.setupSurfaceCallbacksTask = setupSurfaceCallbacksTask;
            return this;
        }
    }

    private MainInitializationCoordinator() {
    }

    public static boolean initializeUiBindings(UiBindingsConfig config) {
        config.bindViewsTask.run();

        TextView startupBuildVersionText = config.activity.findViewById(R.id.startupBuildVersion);
        StartupBuildVersionPresenter.apply(startupBuildVersionText, BuildConfig.WBEAM_BUILD_REV);
        config.setupSurfaceCallbacksTask.run();
        SessionIdentity session = HostApiClient.getSessionIdentity();
        boolean hwAvcDecodeAvailable = DecoderCapabilityInspector.hasHardwareAvcDecoder(config.logTag);
        Log.i(
                config.logTag,
                "startup transport api_impl=" + BuildConfig.WBEAM_API_IMPL
                        + " api=" + HostApiClient.API_BASE
                        + " stream_host=" + BuildConfig.WBEAM_STREAM_HOST
                        + " session=" + session.getSerial() + ":" + session.getStreamPort()
        );
        return hwAvcDecodeAvailable;
    }

    public static final class StartupStateConfig {
        private MainUiState uiState;
        private UiTask applyBuildVariantUiTask;
        private UiTask setDefaultStatsLineTask;
        private UiTask updatePerfHudUnavailableTask;
        private UiTask refreshConnectionScreenTask;
        private UiTask setIdleWaitingStatusTask;
        private StatusPoller statusPoller;

        public StartupStateConfig setUiState(MainUiState uiState) {
            this.uiState = uiState;
            return this;
        }

        public StartupStateConfig setApplyBuildVariantUiTask(UiTask applyBuildVariantUiTask) {
            this.applyBuildVariantUiTask = applyBuildVariantUiTask;
            return this;
        }

        public StartupStateConfig setSetDefaultStatsLineTask(UiTask setDefaultStatsLineTask) {
            this.setDefaultStatsLineTask = setDefaultStatsLineTask;
            return this;
        }

        public StartupStateConfig setUpdatePerfHudUnavailableTask(UiTask updatePerfHudUnavailableTask) {
            this.updatePerfHudUnavailableTask = updatePerfHudUnavailableTask;
            return this;
        }

        public StartupStateConfig setRefreshConnectionScreenTask(UiTask refreshConnectionScreenTask) {
            this.refreshConnectionScreenTask = refreshConnectionScreenTask;
            return this;
        }

        public StartupStateConfig setSetIdleWaitingStatusTask(UiTask setIdleWaitingStatusTask) {
            this.setIdleWaitingStatusTask = setIdleWaitingStatusTask;
            return this;
        }

        public StartupStateConfig setStatusPoller(StatusPoller statusPoller) {
            this.statusPoller = statusPoller;
            return this;
        }
    }

    public static void initializeStartupState(StartupStateConfig config) {
        config.applyBuildVariantUiTask.run();
        config.setDefaultStatsLineTask.run();
        config.updatePerfHudUnavailableTask.run();
        config.uiState.handshakeResolved = false;
        config.refreshConnectionScreenTask.run();
        config.setIdleWaitingStatusTask.run();
        config.statusPoller.start();
    }
}
