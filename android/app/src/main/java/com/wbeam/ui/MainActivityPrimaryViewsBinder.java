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
        private final View statusPanel;
        private final View perfHudPanel;
        private final View debugInfoPanel;
        private final FpsLossGraphView debugFpsGraphView;
        private final View statusLed;
        private final TextView statusText;
        private final TextView detailText;
        private final TextView bpsText;
        private final TextView statsText;
        private final TextView perfHudText;
        private final WebView perfHudWebView;
        private final TextView debugInfoText;
        private final TextView liveLogText;

        private Views(
                View rootLayout,
                View statusPanel,
                View perfHudPanel,
                View debugInfoPanel,
                FpsLossGraphView debugFpsGraphView,
                View statusLed,
                TextView statusText,
                TextView detailText,
                TextView bpsText,
                TextView statsText,
                TextView perfHudText,
                WebView perfHudWebView,
                TextView debugInfoText,
                TextView liveLogText
        ) {
            this.rootLayout = rootLayout;
            this.statusPanel = statusPanel;
            this.perfHudPanel = perfHudPanel;
            this.debugInfoPanel = debugInfoPanel;
            this.debugFpsGraphView = debugFpsGraphView;
            this.statusLed = statusLed;
            this.statusText = statusText;
            this.detailText = detailText;
            this.bpsText = bpsText;
            this.statsText = statsText;
            this.perfHudText = perfHudText;
            this.perfHudWebView = perfHudWebView;
            this.debugInfoText = debugInfoText;
            this.liveLogText = liveLogText;
        }

        public View getRootLayout() {
            return rootLayout;
        }

        public View getStatusPanel() {
            return statusPanel;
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

        public View getStatusLed() {
            return statusLed;
        }

        public TextView getStatusText() {
            return statusText;
        }

        public TextView getDetailText() {
            return detailText;
        }

        public TextView getBpsText() {
            return bpsText;
        }

        public TextView getStatsText() {
            return statsText;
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

        public TextView getLiveLogText() {
            return liveLogText;
        }
    }

    private MainActivityPrimaryViewsBinder() {
    }

    public static Views bind(AppCompatActivity activity) {
        return new Views(
                activity.findViewById(R.id.rootLayout),
                activity.findViewById(R.id.statusPanel),
                activity.findViewById(R.id.perfHudPanel),
                activity.findViewById(R.id.debugInfoPanel),
                activity.findViewById(R.id.debugFpsGraph),
                activity.findViewById(R.id.statusLed),
                activity.findViewById(R.id.statusText),
                activity.findViewById(R.id.detailText),
                activity.findViewById(R.id.bpsText),
                activity.findViewById(R.id.statsText),
                activity.findViewById(R.id.perfHudText),
                activity.findViewById(R.id.perfHudWebView),
                activity.findViewById(R.id.debugInfoText),
                activity.findViewById(R.id.liveLogText)
        );
    }
}
