package com.wbeam.input;

/** Main-thread ownership of one gesture, pinned to its original connection and display. */
public final class TouchGesture {
    private TouchSender target;
    private int displayId;
    private int rotation;

    public void begin(TouchSender sender, int id, int orientation) {
        cancel();
        target = sender;
        displayId = id;
        rotation = orientation;
    }

    public TouchSender targetFor(int id, int orientation) {
        if (id != displayId || orientation != rotation) {
            cancel();
        }
        return target;
    }

    public void displayRemoved(int id) {
        if (id == displayId) {
            cancel();
        }
    }

    public void finish() {
        target = null;
    }

    public void cancel() {
        if (target != null) {
            target.offer(TouchMessages.CANCELLED);
            finish();
        }
    }
}
