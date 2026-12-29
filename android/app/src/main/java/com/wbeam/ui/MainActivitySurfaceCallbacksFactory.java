package com.wbeam.ui;

import android.view.Surface;

public final class MainActivitySurfaceCallbacksFactory {
    @FunctionalInterface
    public interface SurfaceStateHandler {
        void onState(Surface surface, boolean ready);
    }

    @FunctionalInterface
    public interface Action {
        void run();
    }

    private MainActivitySurfaceCallbacksFactory() {
    }

    public static MainActivityUiBinder.SurfaceCallbacks create(
            SurfaceStateHandler onSurfaceCreated,
            SurfaceStateHandler onSurfaceChanged,
            Action onSurfaceDestroyed
    ) {
        return new MainActivityUiBinder.SurfaceCallbacks() {
            @Override
            public void onSurfaceCreated(Surface nextSurface, boolean ready) {
                onSurfaceCreated.onState(nextSurface, ready);
            }

            @Override
            public void onSurfaceChanged(Surface nextSurface, boolean ready) {
                onSurfaceChanged.onState(nextSurface, ready);
            }

            @Override
            public void onSurfaceDestroyed() {
                onSurfaceDestroyed.run();
            }
        };
    }
}
