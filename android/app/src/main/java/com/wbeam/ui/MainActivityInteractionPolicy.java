package com.wbeam.ui;

public final class MainActivityInteractionPolicy {
    private MainActivityInteractionPolicy() {
    }

    public static boolean handleBackNavigation(
            boolean simpleMenuVisible,
            boolean settingsVisible,
            Runnable hideSimpleMenu,
            Runnable hideSettingsPanel
    ) {
        if (simpleMenuVisible) {
            hideSimpleMenu.run();
            return true;
        }
        if (settingsVisible) {
            hideSettingsPanel.run();
            return true;
        }
        return false;
    }
}
