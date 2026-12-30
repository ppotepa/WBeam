package com.wbeam.share;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.os.Build;
import android.os.PersistableBundle;
import android.util.Log;

/** Android's clipboard. */
public final class SystemClipboard implements ClipboardSync.Board {
    private static final String TAG = "WBeamClipboard";
    /** ClipDescription.EXTRA_IS_SENSITIVE, which apps set on older Android too. */
    private static final String SENSITIVE = "android.content.extra.IS_SENSITIVE";

    private final ClipboardManager clipboard;

    public SystemClipboard(ClipboardManager clipboard) {
        this.clipboard = clipboard;
    }

    @Override
    public String read() {
        try {
            ClipDescription description = clipboard.getPrimaryClipDescription();
            if (description == null || isSensitive(description)) {
                return null;
            }
            ClipData clip = clipboard.getPrimaryClip();
            CharSequence text = clip == null || clip.getItemCount() == 0 ? null : clip.getItemAt(0).getText();
            return text == null ? null : text.toString();
        } catch (RuntimeException e) {
            Log.w(TAG, "clipboard not readable: " + e.getClass().getSimpleName());
            return null;
        }
    }

    @Override
    public void write(String text) {
        try {
            clipboard.setPrimaryClip(ClipData.newPlainText(null, text));
        } catch (RuntimeException e) {
            Log.w(TAG, "clipboard not writable: " + e.getClass().getSimpleName());
        }
    }

    private static boolean isSensitive(ClipDescription description) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) {
            return false;
        }
        PersistableBundle extras = description.getExtras();
        return extras != null && extras.getBoolean(SENSITIVE);
    }
}
