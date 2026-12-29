package com.wbeam.ui;

import android.os.Handler;
import android.os.SystemClock;
import android.view.View;
import android.widget.Button;
import android.widget.TextView;

import com.wbeam.R;

/** Bar over the live picture: a tap shows it for a few seconds, another tap hides it. */
public final class LiveBarController {
    private static final long VISIBLE_MS = 5_000L;
    private static final long REFRESH_MS = 1_000L;

    public interface TextProvider {
        String get();
    }

    private final View bar;
    private final TextView text;
    private final Button disconnectButton;
    private final Handler uiHandler;
    private final TextProvider status;
    private boolean disconnecting;
    private long hideAtMs;

    private final Runnable refreshTask = new Runnable() {
        @Override
        public void run() {
            if (!disconnecting && SystemClock.elapsedRealtime() >= hideAtMs) {
                hide();
                return;
            }
            refreshText();
            uiHandler.postDelayed(this, REFRESH_MS);
        }
    };

    public LiveBarController(View bar, Handler uiHandler, TextProvider status, Runnable onDisconnect) {
        this.bar = bar;
        this.uiHandler = uiHandler;
        this.status = status;
        this.text = bar.findViewById(R.id.liveBarText);
        this.disconnectButton = bar.findViewById(R.id.liveBarDisconnect);
        disconnectButton.setOnClickListener(v -> {
            disconnecting = true;
            disconnectButton.setEnabled(false);
            refreshText();
            onDisconnect.run();
        });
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
        uiHandler.removeCallbacks(refreshTask);
        refreshTask.run();
    }

    /** Also ends the "Disconnecting" state, whatever its result. */
    public void hide() {
        uiHandler.removeCallbacks(refreshTask);
        disconnecting = false;
        disconnectButton.setEnabled(true);
        bar.setVisibility(View.GONE);
    }

    private void refreshText() {
        if (disconnecting) {
            text.setText(R.string.live_disconnecting);
        } else {
            text.setText(status.get());
        }
    }
}
