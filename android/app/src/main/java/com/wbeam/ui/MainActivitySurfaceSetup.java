package com.wbeam.ui;

import android.view.Surface;
import android.view.SurfaceView;

@SuppressWarnings("java:S107")
public final class MainActivitySurfaceSetup {
    @FunctionalInterface
    public interface SurfaceStateHandler {
        void onState(Surface nextSurface, boolean ready);
    }

    @FunctionalInterface
    public interface Action {
        void run();
    }

    @SuppressWarnings({"java:S1104", "java:S107"})
    public static final class Input {
        private SurfaceView preview;
        private SurfaceStateHandler onSurfaceCreated;
        private SurfaceStateHandler onSurfaceChanged;
        private Action onSurfaceDestroyed;

        public SurfaceView getPreview() {
            return preview;
        }

        public void setPreview(SurfaceView preview) {
            this.preview = preview;
        }

        public SurfaceStateHandler getOnSurfaceCreated() {
            return onSurfaceCreated;
        }

        public void setOnSurfaceCreated(SurfaceStateHandler onSurfaceCreated) {
            this.onSurfaceCreated = onSurfaceCreated;
        }

        public SurfaceStateHandler getOnSurfaceChanged() {
            return onSurfaceChanged;
        }

        public void setOnSurfaceChanged(SurfaceStateHandler onSurfaceChanged) {
            this.onSurfaceChanged = onSurfaceChanged;
        }

        public Action getOnSurfaceDestroyed() {
            return onSurfaceDestroyed;
        }

        public void setOnSurfaceDestroyed(Action onSurfaceDestroyed) {
            this.onSurfaceDestroyed = onSurfaceDestroyed;
        }
    }

    private MainActivitySurfaceSetup() {
    }

    public static void setup(Input input) {
        MainActivityUiBinder.setupSurfaceCallbacks(
                input.getPreview(),
                MainActivitySurfaceCallbacksFactory.create(
                        input.getOnSurfaceCreated()::onState,
                        input.getOnSurfaceChanged()::onState,
                        input.getOnSurfaceDestroyed()::run
                )
        );
    }
}
