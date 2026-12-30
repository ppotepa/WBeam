package com.wbeam.ui;

import android.os.Handler;
import android.os.SystemClock;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.TextView;

import com.wbeam.R;

/**
 * Bar over the live picture: a tap shows it for a few seconds, another tap hides it.
 * While touches go to the computer, a small handle at the top edge takes that tap.
 * With a screen reader it stays until it is closed, however long reading it takes.
 */
public final class LiveBarController {
    private static final long VISIBLE_MS = 5_000L;
    private static final long REFRESH_MS = 1_000L;
    private static final float HANDLE_REST_ALPHA = 0.4f;

    public interface TextProvider {
        String get();
    }

    public interface ScreenReader {
        boolean isOn();
    }

    private final View bar;
    private final View handle;
    private final TextView text;
    private final Button disconnectButton;
    private final View keyboardButton;
    private final Handler uiHandler;
    private final TextProvider status;
    private final ScreenReader screenReader;
    private boolean disconnecting;
    private long hideAtMs;
    private boolean touchMode;

    private final Runnable refreshTask = new Runnable() {
        @Override
        public void run() {
            if (expired(SystemClock.elapsedRealtime(), hideAtMs, disconnecting, screenReader.isOn())) {
                hide();
                return;
            }
            refreshText();
            uiHandler.postDelayed(this, REFRESH_MS);
        }
    };

    static boolean expired(long nowMs, long hideAtMs, boolean disconnecting, boolean screenReader) {
        return !disconnecting && !screenReader && nowMs >= hideAtMs;
    }

    public LiveBarController(View bar, View handle, Handler uiHandler, TextProvider status,
            Runnable onDisconnect, Runnable onKeyboard, ScreenReader screenReader) {
        this.screenReader = screenReader;
        this.bar = bar;
        this.handle = handle;
        handle.setOnClickListener(v -> toggle());
        this.uiHandler = uiHandler;
        this.status = status;
        this.text = bar.findViewById(R.id.liveBarText);
        this.disconnectButton = bar.findViewById(R.id.liveBarDisconnect);
        this.keyboardButton = bar.findViewById(R.id.liveBarKeyboard);
        keyboardButton.setOnClickListener(v -> {
            hide();
            onKeyboard.run();
        });
        disconnectButton.setOnClickListener(v -> {
            disconnecting = true;
            disconnectButton.setEnabled(false);
            refreshText();
            onDisconnect.run();
        });
    }

    /** The bar opens once by itself, so that it is clear what the handle is for. */
    public void setTouchMode(boolean enabled) {
        if (touchMode == enabled) {
            return;
        }
        touchMode = enabled;
        handle.setVisibility(enabled ? View.VISIBLE : View.GONE);
        // Typing goes where touches go.
        keyboardButton.setVisibility(enabled ? View.VISIBLE : View.GONE);
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) bar.getLayoutParams();
        params.gravity = Gravity.CENTER_HORIZONTAL | (enabled ? Gravity.TOP : Gravity.BOTTOM);
        bar.setLayoutParams(params);
        if (enabled && bar.getVisibility() != View.VISIBLE) {
            toggle();
        }
    }

    public void toggle() {
        if (disconnecting) {
            return;
        }
        if (bar.getVisibility() == View.VISIBLE) {
            hide();
            return;
        }
        hideAtMs = SystemClock.elapsedRealtime() + VISIBLE_MS;
        bar.setVisibility(View.VISIBLE);
        handle.setAlpha(1f);
        uiHandler.removeCallbacks(refreshTask);
        refreshTask.run();
    }

    /** Also ends the "Disconnecting" state, whatever its result. */
    public void hide() {
        uiHandler.removeCallbacks(refreshTask);
        disconnecting = false;
        disconnectButton.setEnabled(true);
        bar.setVisibility(View.GONE);
        handle.setAlpha(HANDLE_REST_ALPHA);
    }

    private void refreshText() {
        if (disconnecting) {
            text.setText(R.string.live_disconnecting);
        } else {
            text.setText(status.get());
        }
    }
}
