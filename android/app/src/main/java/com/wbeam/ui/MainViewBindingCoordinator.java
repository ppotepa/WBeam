package com.wbeam.ui;

import android.view.SurfaceView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.R;
import com.wbeam.input.ImmersiveModeController;

@SuppressWarnings({"java:S1104", "java:S107"})
public final class MainViewBindingCoordinator {
    @SuppressWarnings("java:S1104")
    public static final class BoundViews {
        private MainActivityPrimaryViewsBinder.Views primaryViews;
        private SurfaceView previewSurface;
        private ImmersiveModeController immersiveModeController;

        public MainActivityPrimaryViewsBinder.Views getPrimaryViews() {
            return primaryViews;
        }

        public void setPrimaryViews(MainActivityPrimaryViewsBinder.Views primaryViews) {
            this.primaryViews = primaryViews;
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
    }

    private MainViewBindingCoordinator() {
    }

    public static BoundViews bind(AppCompatActivity activity) {
        BoundViews out = new BoundViews();
        out.setPrimaryViews(MainActivityPrimaryViewsBinder.bind(activity));
        out.setPreviewSurface(activity.findViewById(R.id.previewSurface));
        out.setImmersiveModeController(
                new ImmersiveModeController(activity, out.getPrimaryViews().getRootLayout())
        );
        MainActivityUiBinder.setupHudWebView(out.getPrimaryViews().getPerfHudWebView());
        return out;
    }
}
