package com.wbeam.input;

import static org.junit.Assert.assertEquals;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

public class TouchKeyStoreTest {
    @Rule
    public final TemporaryFolder folder = new TemporaryFolder();

    @Test
    public void theKeyOutlivesTheAppUntilTouchIsOff() {
        String key = "00112233445566778899aabbccddeeff";
        assertEquals("", TouchKeyStore.read(folder.getRoot()));
        TouchKeyStore.write(folder.getRoot(), key);
        assertEquals(key, TouchKeyStore.read(folder.getRoot()));
        TouchKeyStore.write(folder.getRoot(), "");
        assertEquals("", TouchKeyStore.read(folder.getRoot()));
        TouchKeyStore.write(folder.getRoot(), "");
    }
}
