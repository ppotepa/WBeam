package com.wbeam.ui;

import android.view.View;
import android.webkit.WebView;
import android.widget.TextView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.R;
import com.wbeam.widget.FpsLossGraphView;

public final class MainActivityPrimaryViewsBinder {
    @SuppressWarnings({"java:S1104", "java:S107"})
    public static final class Views {
        private final View rootLayout;
        private final View perfHudPanel;
        private final View debugInfoPanel;
        private final FpsLossGraphView debugFpsGraphView;
        private final TextView perfHudText;
        private final WebView perfHudWebView;
        private final TextView debugInfoText;

        private Views(
                View rootLayout,
                View perfHudPanel,
                View debugInfoPanel,
                FpsLossGraphView debugFpsGraphView,
                TextView perfHudText,
                WebView perfHudWebView,
                TextView debugInfoText
        ) {
            this.rootLayout = rootLayout;
            this.perfHudPanel = perfHudPanel;
            this.debugInfoPanel = debugInfoPanel;
            this.debugFpsGraphView = debugFpsGraphView;
            this.perfHudText = perfHudText;
            this.perfHudWebView = perfHudWebView;
            this.debugInfoText = debugInfoText;
        }

        public View getRootLayout() {
            return rootLayout;
        }

        public View getPerfHudPanel() {
            return perfHudPanel;
        }

        public View getDebugInfoPanel() {
            return debugInfoPanel;
        }

        public FpsLossGraphView getDebugFpsGraphView() {
            return debugFpsGraphView;
        }

        public TextView getPerfHudText() {
            return perfHudText;
        }

        public WebView getPerfHudWebView() {
            return perfHudWebView;
        }

        public TextView getDebugInfoText() {
            return debugInfoText;
        }
    }

    private MainActivityPrimaryViewsBinder() {
    }

    public static Views bind(AppCompatActivity activity) {
        return new Views(
                activity.findViewById(R.id.rootLayout),
                activity.findViewById(R.id.perfHudPanel),
                activity.findViewById(R.id.debugInfoPanel),
                activity.findViewById(R.id.debugFpsGraph),
                activity.findViewById(R.id.perfHudText),
                activity.findViewById(R.id.perfHudWebView),
                activity.findViewById(R.id.debugInfoText)
        );
    }
}
