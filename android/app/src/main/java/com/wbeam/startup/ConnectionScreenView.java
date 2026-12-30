package com.wbeam.startup;

import android.app.Activity;
import android.view.View;
import android.widget.Button;
import android.widget.TextView;

import com.wbeam.R;

/** Shows a {@link ConnectionScreen} over the picture area. */
public final class ConnectionScreenView {
    private static final long FADE_OUT_MS = 180L;

    private final Activity activity;
    private final View root;
    private final TextView title;
    private final TextView text;
    private final View progress;
    private final Button actionButton;
    private final Button detailsButton;
    private final View detailsPanel;
    private final TextView detailsText;
    private boolean visible;
    private ConnectionScreen.Kind shown;

    public ConnectionScreenView(Activity activity, Runnable onTryAgain, Runnable onGetApp) {
        this.activity = activity;
        root = activity.findViewById(R.id.connectionScreen);
        title = activity.findViewById(R.id.connectionTitle);
        text = activity.findViewById(R.id.connectionText);
        progress = activity.findViewById(R.id.connectionProgress);
        actionButton = activity.findViewById(R.id.connectionTryAgain);
        detailsButton = activity.findViewById(R.id.connectionDetailsButton);
        detailsPanel = activity.findViewById(R.id.connectionDetails);
        detailsText = activity.findViewById(R.id.connectionDetailsText);
        visible = root.getVisibility() == View.VISIBLE;

        actionButton.setOnClickListener(v -> (shown == ConnectionScreen.Kind.VERSIONS_DIFFER_BY_CABLE
                ? onGetApp : onTryAgain).run());
        detailsButton.setOnClickListener(v -> {
            boolean show = detailsPanel.getVisibility() != View.VISIBLE;
            detailsPanel.setVisibility(show ? View.VISIBLE : View.GONE);
            detailsButton.setText(show ? R.string.screen_details_hide : R.string.screen_details_show);
        });
    }

    public void show(ConnectionScreen screen, String details) {
        ConnectionScreen.Kind kind = screen.kind;
        if (kind == ConnectionScreen.Kind.HIDDEN) {
            hide();
            return;
        }
        shown = kind;
        setText(title, format(kind.title, screen.titleDetail));
        setText(text, format(kind.text, screen.textDetail));
        setText(detailsText, details);
        progress.setVisibility(kind.busy ? View.VISIBLE : View.GONE);
        if (kind.action != 0) {
            setText(actionButton, activity.getString(kind.action));
        }
        actionButton.setVisibility(kind.action != 0 ? View.VISIBLE : View.GONE);
        if (!visible) {
            visible = true;
            root.animate().cancel(); // a running fade-out would hide the screen again
            root.setAlpha(1f);
            root.setVisibility(View.VISIBLE);
        }
    }

    private void hide() {
        if (!visible) {
            return;
        }
        visible = false;
        root.animate()
                .alpha(0f)
                .setDuration(FADE_OUT_MS)
                .withEndAction(() -> root.setVisibility(View.GONE))
                .start();
    }

    private String format(int resource, String detail) {
        return activity.getString(
                resource,
                activity.getString(R.string.app_name),
                detail != null ? detail : activity.getString(R.string.screen_unknown_host)
        );
    }

    /** Leaves unchanged text alone so that screen readers do not repeat it. */
    private static void setText(TextView view, String value) {
        if (!value.contentEquals(view.getText())) {
            view.setText(value);
        }
    }
}
