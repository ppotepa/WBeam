package com.wbeam.ui;

import android.view.SurfaceView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.R;
import com.wbeam.input.CursorOverlayController;
import com.wbeam.input.ImmersiveModeController;

@SuppressWarnings({"java:S1104", "java:S107"})
public final class MainViewBindingCoordinator {
    @SuppressWarnings("java:S1104")
    public static final class BoundViews {
        private MainActivityPrimaryViewsBinder.Views primaryViews;
        private MainActivityControlViewsBinder.Views controlViews;
        private SurfaceView previewSurface;
        private ImmersiveModeController immersiveModeController;
        private SettingsPanelController settingsPanelController;
        private CursorOverlayController cursorOverlayController;

        public MainActivityPrimaryViewsBinder.Views getPrimaryViews() {
            return primaryViews;
        }

        public void setPrimaryViews(MainActivityPrimaryViewsBinder.Views primaryViews) {
            this.primaryViews = primaryViews;
        }

        public MainActivityControlViewsBinder.Views getControlViews() {
            return controlViews;
        }

        public void setControlViews(MainActivityControlViewsBinder.Views controlViews) {
            this.controlViews = controlViews;
        }

        public SurfaceView getPreviewSurface() {
            return previewSurface;
        }

        public void setPreviewSurface(SurfaceView previewSurface) {
            this.previewSurface = previewSurface;
        }

        public ImmersiveModeController getImmersiveModeController() {
            return immersiveModeController;
        }

        public void setImmersiveModeController(ImmersiveModeController immersiveModeController) {
            this.immersiveModeController = immersiveModeController;
        }

        public SettingsPanelController getSettingsPanelController() {
            return settingsPanelController;
        }

        public void setSettingsPanelController(SettingsPanelController settingsPanelController) {
            this.settingsPanelController = settingsPanelController;
        }

        public CursorOverlayController getCursorOverlayController() {
            return cursorOverlayController;
        }

        public void setCursorOverlayController(CursorOverlayController cursorOverlayController) {
            this.cursorOverlayController = cursorOverlayController;
        }
    }

    private MainViewBindingCoordinator() {
    }

    public static BoundViews bind(AppCompatActivity activity) {
        BoundViews out = new BoundViews();
        out.setPrimaryViews(MainActivityPrimaryViewsBinder.bind(activity));
        out.setControlViews(MainActivityControlViewsBinder.bind(activity));
        out.setPreviewSurface(activity.findViewById(R.id.previewSurface));
        out.setImmersiveModeController(
                new ImmersiveModeController(activity, out.getPrimaryViews().getRootLayout())
        );
        out.setSettingsPanelController(new SettingsPanelController(out.getPrimaryViews().getSettingsPanel()));
        out.setCursorOverlayController(new CursorOverlayController(
                out.getPrimaryViews().getCursorOverlay(),
                out.getControlViews().getCursorOverlayButton()
        ));
        MainActivityUiBinder.setupHudWebView(out.getPrimaryViews().getPerfHudWebView());
        return out;
    }
}
