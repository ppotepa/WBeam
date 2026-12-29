package com.wbeam.ui;

import android.graphics.Color;
import android.os.Handler;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.webkit.WebSettings;
import android.webkit.WebView;

public final class MainActivityUiBinder {
    public interface SurfaceCallbacks {
        void onSurfaceCreated(Surface surface, boolean ready);
        void onSurfaceChanged(Surface surface, boolean ready);
        void onSurfaceDestroyed();
    }

    private MainActivityUiBinder() {
    }

    public static void setupHudWebView(WebView perfHudWebView) {
        if (perfHudWebView == null) {
            return;
        }
        WebSettings settings = perfHudWebView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(false);
        settings.setAllowFileAccess(false);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);
        settings.setUseWideViewPort(false);
        settings.setLoadWithOverviewMode(false);
        perfHudWebView.setBackgroundColor(Color.TRANSPARENT);
        perfHudWebView.setLayerType(View.LAYER_TYPE_NONE, null);
        perfHudWebView.setVerticalScrollBarEnabled(false);
        perfHudWebView.setHorizontalScrollBarEnabled(false);
        perfHudWebView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        perfHudWebView.setPadding(0, 0, 0, 0);
        perfHudWebView.setInitialScale(100);
    }

    public static void setupSurfaceCallbacks(SurfaceView preview, SurfaceCallbacks callbacks) {
        preview.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override
            public void surfaceCreated(SurfaceHolder holder) {
                Surface surface = holder.getSurface();
                callbacks.onSurfaceCreated(surface, surface != null && surface.isValid());
            }

            @Override
            public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
                Surface surface = holder.getSurface();
                callbacks.onSurfaceChanged(surface, surface != null && surface.isValid());
            }

            @Override
            public void surfaceDestroyed(SurfaceHolder holder) {
                callbacks.onSurfaceDestroyed();
            }
        });
    }

    public static void bindDebugInfoTouchFade(
            View debugInfoPanel,
            Handler uiHandler,
            Runnable fadeTask,
            float touchAlpha,
            long resetDelayMs
    ) {
        if (debugInfoPanel != null) {
            debugInfoPanel.setOnTouchListener((v, event) -> {
                int action = event.getActionMasked();
                if (action == MotionEvent.ACTION_DOWN
                        || action == MotionEvent.ACTION_MOVE
                        || action == MotionEvent.ACTION_UP) {
                    debugInfoPanel.setAlpha(touchAlpha);
                    uiHandler.removeCallbacks(fadeTask);
                    uiHandler.postDelayed(fadeTask, resetDelayMs);
                }
                return false;
            });
        }
    }

    public static void applyVisibility(int visibility, View... views) {
        for (View view : views) {
            if (view != null) {
                view.setVisibility(visibility);
            }
        }
    }
}
