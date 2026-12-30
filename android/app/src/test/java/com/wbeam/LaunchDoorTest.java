package com.wbeam;

import static org.junit.Assert.assertEquals;

import org.junit.Test;
import org.w3c.dom.Element;
import org.w3c.dom.NodeList;

import java.io.File;

import javax.xml.parsers.DocumentBuilderFactory;

public class LaunchDoorTest {
    /** Whoever may start this name may point the app at a session of their own. */
    @Test public void onlyAdbGetsThroughTheNameThatNamesASession() throws Exception {
        NodeList aliases = DocumentBuilderFactory.newInstance().newDocumentBuilder()
                .parse(new File("src/main/AndroidManifest.xml"))
                .getElementsByTagName("activity-alias");
        assertEquals(1, aliases.getLength());
        Element alias = (Element) aliases.item(0);
        assertEquals(MainActivity.PANEL_LAUNCH,
                "com.wbeam" + alias.getAttribute("android:name"));
        assertEquals("android.permission.DUMP", alias.getAttribute("android:permission"));
        assertEquals(".MainActivity", alias.getAttribute("android:targetActivity"));
    }
}
