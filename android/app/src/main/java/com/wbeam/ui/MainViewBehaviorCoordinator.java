package com.wbeam.ui;

import android.view.Surface;
import android.view.SurfaceView;
import android.view.View;

import com.wbeam.ui.state.MainUiState;
import com.wbeam.widget.FpsLossGraphView;

public final class MainViewBehaviorCoordinator {
    public interface SurfaceChangedHandler {
        void onChanged(Surface surface, boolean ready);
    }

    public interface SurfaceDestroyedHandler {
        void onDestroyed();
    }

    public interface UiTask {
        void run();
    }

    public interface OverlayVisibilityApplier {
        void apply(boolean visible);
    }

    private MainViewBehaviorCoordinator() {
    }

    @SuppressWarnings("java:S107")
    public static final class BuildVariantUiInput {
        private boolean buildDebug;
        private MainUiState uiState;
        private FpsLossGraphView debugFpsGraphView;
        private int debugFpsGraphPoints;
        private View debugInfoPanel;
        private UiTask forceFullscreenTask;
        private OverlayVisibilityApplier overlayVisibilityApplier;
        private UiTask startDebugGraphSamplingTask;
        private UiTask refreshDebugInfoOverlayTask;
        private UiTask stopDebugGraphSamplingTask;

        public BuildVariantUiInput setBuildDebug(boolean value) { buildDebug = value; return this; }
        public BuildVariantUiInput setUiState(MainUiState value) { uiState = value; return this; }
        public BuildVariantUiInput setDebugFpsGraphView(FpsLossGraphView value) { debugFpsGraphView = value; return this; }
        public BuildVariantUiInput setDebugFpsGraphPoints(int value) { debugFpsGraphPoints = value; return this; }
        public BuildVariantUiInput setDebugInfoPanel(View value) { debugInfoPanel = value; return this; }
        public BuildVariantUiInput setForceFullscreenTask(UiTask value) { forceFullscreenTask = value; return this; }
        public BuildVariantUiInput setOverlayVisibilityApplier(OverlayVisibilityApplier value) { overlayVisibilityApplier = value; return this; }
        public BuildVariantUiInput setStartDebugGraphSamplingTask(UiTask value) { startDebugGraphSamplingTask = value; return this; }
        public BuildVariantUiInput setRefreshDebugInfoOverlayTask(UiTask value) { refreshDebugInfoOverlayTask = value; return this; }
        public BuildVariantUiInput setStopDebugGraphSamplingTask(UiTask value) { stopDebugGraphSamplingTask = value; return this; }
    }

    public static void setupSurfaceCallbacks(
            SurfaceView previewSurface,
            SurfaceChangedHandler onSurfaceCreated,
            SurfaceChangedHandler onSurfaceChanged,
            SurfaceDestroyedHandler onSurfaceDestroyed
    ) {
        MainActivitySurfaceSetup.Input input = new MainActivitySurfaceSetup.Input();
        input.setPreview(previewSurface);
        input.setOnSurfaceCreated(onSurfaceCreated::onChanged);
        input.setOnSurfaceChanged(onSurfaceChanged::onChanged);
        input.setOnSurfaceDestroyed(onSurfaceDestroyed::onDestroyed);
        MainActivitySurfaceSetup.setup(input);
    }

    public static void applyBuildVariantUi(BuildVariantUiInput input) {
        BuildVariantUiCoordinator.apply(
                input.buildDebug,
                input.uiState.debugOverlayVisible,
                input.debugFpsGraphView,
                input.debugFpsGraphPoints,
                input.debugInfoPanel,
                input.forceFullscreenTask::run,
                input.overlayVisibilityApplier::apply,
                input.startDebugGraphSamplingTask::run,
                input.refreshDebugInfoOverlayTask::run,
                input.stopDebugGraphSamplingTask::run
        );
    }

    public static void setDebugOverlayVisible(
            MainUiState uiState,
            boolean buildDebug,
            boolean visible,
            View debugInfoPanel,
            View perfHudPanel
    ) {
        uiState.debugOverlayVisible = visible;
        MainActivityRuntimeStateView.applyDebugOverlayVisibility(
                buildDebug,
                visible,
                debugInfoPanel,
                perfHudPanel
        );
    }
}
