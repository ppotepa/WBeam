package com.wbeam.usb;

import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.Charset;
import java.security.SecureRandom;
import java.util.Locale;

/**
 * Names this installation to the computer, which has no adb serial to go by. Random, and in the
 * folder that Android never copies to a backup, so that two devices never share it.
 */
final class InstallationId {
    private static final String TAG = "WBeamCable";
    private static final Charset ASCII = Charset.forName("US-ASCII");
    private static final String FILE_NAME = "installation-id";

    private InstallationId() {
    }

    static String read(File noBackupDir) {
        File file = new File(noBackupDir, FILE_NAME);
        try (BufferedReader in = new BufferedReader(
                new InputStreamReader(new FileInputStream(file), ASCII))) {
            String stored = in.readLine();
            if (stored != null && stored.matches("[0-9a-f]{16}")) {
                return stored;
            }
        } catch (IOException e) {
            // Not made yet.
        }
        String made = String.format(Locale.US, "%016x", new SecureRandom().nextLong());
        try (FileOutputStream out = new FileOutputStream(file)) {
            out.write(made.getBytes(ASCII));
        } catch (IOException e) {
            Log.w(TAG, "the computer will see a new device next time: " + e.getMessage());
        }
        return made;
    }
}
