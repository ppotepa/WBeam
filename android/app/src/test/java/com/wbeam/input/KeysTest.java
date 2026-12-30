package com.wbeam.input;

import static org.junit.Assert.assertEquals;

import android.view.KeyEvent;

import org.junit.Test;

public class KeysTest {
    @Test public void theScanCodeIsTheKeyOfTheComputer() {
        // A keyboard set to another layout: the place of the key counts, not the letter.
        assertEquals(16, Keys.evdev(16, KeyEvent.KEYCODE_A));
    }

    @Test public void withoutAScanCodeTheKeyIsFoundByItsName() {
        int[][] keys = {{KeyEvent.KEYCODE_A, 30}, {KeyEvent.KEYCODE_Z, 44}, {KeyEvent.KEYCODE_1, 2},
                {KeyEvent.KEYCODE_0, 11}, {KeyEvent.KEYCODE_F10, 68}, {KeyEvent.KEYCODE_F12, 88},
                {KeyEvent.KEYCODE_ENTER, 28}, {KeyEvent.KEYCODE_DEL, 14}, {KeyEvent.KEYCODE_DPAD_LEFT, 105},
                {KeyEvent.KEYCODE_CTRL_LEFT, 29}, {KeyEvent.KEYCODE_NUMPAD_7, 71}};
        for (int[] key : keys) {
            assertEquals("key code " + key[0], key[1], Keys.evdev(0, key[0]));
        }
    }

    @Test public void volumePowerMediaAndHomeStayWithAndroid() {
        for (int key : new int[]{KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN,
                KeyEvent.KEYCODE_POWER, KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_HOME}) {
            assertEquals("key code " + key, 0, Keys.evdev(115, key));
        }
    }
}
