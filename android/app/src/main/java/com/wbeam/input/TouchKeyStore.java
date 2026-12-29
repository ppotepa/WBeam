package com.wbeam.input;

import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.Charset;

/**
 * Keeps the touch key for when the app is closed and opened again while the picture goes on.
 * In the cache folder, because Android never copies that one to a backup.
 */
public final class TouchKeyStore {
    private static final String TAG = "WBeamTouch";
    private static final Charset ASCII = Charset.forName("US-ASCII");

    private TouchKeyStore() {
    }

    /** An empty key removes the stored one. */
    public static void write(File cacheDir, String key) {
        File file = fileIn(cacheDir);
        if (key.isEmpty()) {
            if (file.exists() && !file.delete()) {
                Log.w(TAG, "cannot remove the touch key");
            }
            return;
        }
        try (FileOutputStream out = new FileOutputStream(file)) {
            out.write(key.getBytes(ASCII));
        } catch (IOException e) {
            Log.w(TAG, "touch will be off after a restart of the app: " + e.getMessage());
        }
    }

    /** Empty when there is none. */
    public static String read(File cacheDir) {
        byte[] bytes = new byte[TouchMessages.KEY_LENGTH];
        try (FileInputStream in = new FileInputStream(fileIn(cacheDir))) {
            return in.read(bytes) == bytes.length ? new String(bytes, ASCII) : "";
        } catch (IOException e) {
            return "";
        }
    }

    private static File fileIn(File cacheDir) {
        return new File(cacheDir, "touch-key");
    }
}
