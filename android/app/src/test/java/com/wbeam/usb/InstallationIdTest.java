package com.wbeam.usb;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

import java.io.IOException;

public class InstallationIdTest {
    @Rule public final TemporaryFolder folder = new TemporaryFolder();

    @Test public void theComputerSeesTheSameDeviceAfterARestartAndAnotherOneAsAnother()
            throws IOException {
        java.io.File first = folder.newFolder("first");
        String id = InstallationId.read(first);
        assertTrue(id, id.matches("[0-9a-f]{16}"));
        assertEquals(id, InstallationId.read(first));
        assertNotEquals(id, InstallationId.read(folder.newFolder("second")));
    }
}
