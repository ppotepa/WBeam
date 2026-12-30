package com.wbeam.share;

import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.view.View;
import android.widget.Button;
import android.widget.ProgressBar;
import android.widget.TextView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.R;
import com.wbeam.api.FileSender;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionStore;

import java.util.ArrayList;
import java.util.List;

/**
 * "Send to computer" in Android's share sheet: uploads what was shared into the download folder
 * of the computer that shows its picture on this device. The permission to read the files
 * lasts as long as this window.
 */
public final class SendActivity extends AppCompatActivity {
    private TextView text;
    private ProgressBar progress;
    private Button close;
    private volatile boolean cancelled;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_send);
        text = findViewById(R.id.sendText);
        progress = findViewById(R.id.sendProgress);
        close = findViewById(R.id.sendClose);
        close.setOnClickListener(v -> finish());
        setFinishOnTouchOutside(false);

        List<Uri> shared = shared(getIntent());
        if (shared.isEmpty()) {
            finished(getString(R.string.send_nothing));
            return;
        }
        HostApiClient.setSessionIdentity(
                SessionStore.restore(getCacheDir(), HostApiClient.getSessionIdentity()));
        text.setText(R.string.send_looking);
        new Thread(() -> send(shared), "wbeam-send").start();
    }

    @Override
    protected void onDestroy() {
        cancelled = true;
        super.onDestroy();
    }

    /**
     * Only what another app hands over to be read, never a path. Any app can send anything
     * here, and a crash would take the live picture down with it.
     */
    @SuppressWarnings("deprecation")
    static List<Uri> shared(Intent intent) {
        List<Object> files = new ArrayList<>();
        try {
            if (Intent.ACTION_SEND.equals(intent.getAction())) {
                files.add(intent.getParcelableExtra(Intent.EXTRA_STREAM));
            } else if (Intent.ACTION_SEND_MULTIPLE.equals(intent.getAction())) {
                List<?> many = intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
                if (many != null) {
                    files.addAll(many);
                }
            }
        } catch (RuntimeException e) {
            // Extras of a kind this app does not know cannot be read at all.
            files.clear();
        }
        List<Uri> content = new ArrayList<>();
        for (Object file : files) {
            if (file instanceof Uri && "content".equals(((Uri) file).getScheme())) {
                content.add((Uri) file);
            }
        }
        return content;
    }

    private void send(List<Uri> shared) {
        List<FileSender.Item> items = new ArrayList<>();
        for (Uri uri : shared) {
            items.add(item(uri));
        }
        FileSender.Result result = FileSender.send(items, (index, name, sent, length) -> {
            runOnUiThread(() -> showProgress(index, items.size(), name, sent, length));
            return !cancelled;
        });
        runOnUiThread(() -> finished(describe(result)));
    }

    private FileSender.Item item(Uri uri) {
        String name = null;
        long length = -1L;
        try (Cursor cursor = getContentResolver().query(
                uri, new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.isNull(0) ? null : cursor.getString(0);
                length = cursor.isNull(1) ? -1L : cursor.getLong(1);
            }
        } catch (RuntimeException e) {
            // Some apps answer no questions about their files; the bytes are what counts.
        }
        if (name == null || name.isEmpty()) {
            name = uri.getLastPathSegment() == null ? "file" : uri.getLastPathSegment();
        }
        // The length of a file that is still written would cut it short.
        return new FileSender.Item(name, length > 0 ? length : -1L,
                () -> getContentResolver().openInputStream(uri));
    }

    private void showProgress(int index, int count, String name, long sent, long length) {
        text.setText(count == 1
                ? getString(R.string.send_sending, name)
                : getString(R.string.send_sending_of, name, index + 1, count));
        progress.setIndeterminate(length <= 0);
        if (length > 0) {
            progress.setProgress((int) Math.min(1000L, sent * 1000L / length));
        }
    }

    private void finished(String message) {
        text.setText(message);
        progress.setVisibility(View.GONE);
        close.setText(R.string.send_close);
    }

    private String describe(FileSender.Result result) {
        int count = result.sent.size();
        String arrived = count == 0 ? ""
                : count == 1 ? getString(R.string.send_done_one, result.sent.get(0))
                : getResources().getQuantityString(R.plurals.send_done, count, count);
        if (result.problem == FileSender.Problem.NONE) {
            return arrived;
        }
        String failure = failure(result);
        return arrived.isEmpty() ? failure : arrived + "\n" + failure;
    }

    private String failure(FileSender.Result result) {
        switch (result.problem) {
            case NO_COMPUTER:
                return getString(R.string.send_no_computer, getString(R.string.app_name));
            case NO_PICTURE:
                return getString(R.string.send_no_picture, getString(R.string.app_name));
            case NOT_ALLOWED:
                return getString(R.string.send_not_allowed, getString(R.string.app_name));
            case TOO_MANY:
                return getString(R.string.send_too_many, FileSender.MOST);
            case UNREADABLE:
                return getString(R.string.send_unreadable, result.detail);
            default:
                return getString(R.string.send_failed, result.detail);
        }
    }
}
