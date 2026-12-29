package com.wbeam.ui;

import com.wbeam.input.ImmersiveModeController;

public final class MainUiControlsCoordinator {
    private MainUiControlsCoordinator() {
    }

    public static void enterFullscreen(ImmersiveModeController immersiveModeController) {
        if (immersiveModeController != null) {
            immersiveModeController.enterFullscreen();
        }
    }

    public static void enforceImmersiveModeIfNeeded(ImmersiveModeController immersiveModeController) {
        if (immersiveModeController != null) {
            immersiveModeController.enforceImmersiveModeIfNeeded();
        }
    }

    public static void setScreenAlwaysOn(
            ImmersiveModeController immersiveModeController,
            boolean enable
    ) {
        if (immersiveModeController != null) {
            immersiveModeController.setScreenAlwaysOn(enable);
        }
    }
}
