package com.wbeam.api;

import android.util.Log;

import com.wbeam.startup.LocalVideoState;

import org.json.JSONException;

import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/** Sends files, one after the other, into the download folder of the computer. */
public final class FileSender {
    private static final String TAG = "WBeamFiles";
    /** Any app can open the share sheet with as many files as it likes. */
    public static final int MOST = 20;

    public interface Source {
        InputStream open() throws IOException;
    }

    public static final class Item {
        final String name;
        /** -1 when nobody knows. */
        final long length;
        final Source source;

        public Item(String name, long length, Source source) {
            this.name = name;
            this.length = length;
            this.source = source;
        }
    }

    public interface Listener {
        /** @return false to give up */
        boolean onProgress(int index, String name, long sent, long length);
    }

    public enum Problem {
        NONE,
        NO_COMPUTER,
        NO_PICTURE,
        NOT_ALLOWED,
        TOO_MANY,
        UNREADABLE,
        FAILED
    }

    public static final class Result {
        /** The names the computer gave the files that arrived. */
        public final List<String> sent = new ArrayList<>();
        public Problem problem = Problem.NONE;
        /** The file it happened to. */
        public String detail = "";

        private Result failed(Problem what, String about) {
            problem = what;
            detail = about;
            return this;
        }
    }

    private FileSender() {
    }

    public static Result send(List<Item> items, Listener listener) {
        Result result = new Result();
        if (items.size() > MOST) {
            return result.failed(Problem.TOO_MANY, "");
        }
        try {
            // Only a computer that shows a picture here is one the user is working with.
            String state = HostApiClient.getStatus().optString("state").toUpperCase(Locale.US);
            if (!LocalVideoState.isActive(state)) {
                return result.failed(Problem.NO_PICTURE, "");
            }
        } catch (IOException | JSONException e) {
            return result.failed(Problem.NO_COMPUTER, "");
        }
        for (int i = 0; i < items.size(); i++) {
            Item item = items.get(i);
            int index = i;
            InputStream data = null;
            try {
                data = item.source.open();
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, "cannot open a shared file: " + e.getClass().getSimpleName());
            }
            // Android answers null for a file whose app is gone.
            if (data == null) {
                return result.failed(Problem.UNREADABLE, item.name);
            }
            try (InputStream open = data) {
                result.sent.add(HostApiClient.upload(item.name, item.length, open,
                        sent -> listener.onProgress(index, item.name, sent, item.length)));
            } catch (IOException | JSONException | RuntimeException e) {
                String answer = String.valueOf(e.getMessage());
                // 401 or 409: the picture was stopped meanwhile.
                Problem problem = answer.startsWith("HTTP 403") ? Problem.NOT_ALLOWED
                        : answer.startsWith("HTTP 401") || answer.startsWith("HTTP 409")
                                ? Problem.NO_PICTURE : Problem.FAILED;
                return result.failed(problem, item.name);
            }
        }
        return result;
    }
}
