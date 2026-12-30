package com.wbeam.input;

import android.view.MotionEvent;

import java.util.ArrayList;
import java.util.List;

/**
 * One moment of the touch screen, the pen or the mouse: what of a {@link MotionEvent} the
 * computer needs, in a form that tests can make.
 */
final class Motion {
    final int action;
    final int actionIndex;
    final long timeMs;
    int flags;
    int buttons;
    int source;
    final int count;
    final int[] id;
    final int[] tool;
    final float[] x;
    final float[] y;
    final float[] pressure;
    /** Angle of the pen from upright, radians. */
    final float[] tilt;
    /** Where the pen points, radians clockwise from up. */
    final float[] orientation;
    /** Wheel steps, away from the user and to the right positive. */
    float vscroll;
    float hscroll;

    Motion(int action, int actionIndex, long timeMs, int count) {
        this.action = action;
        this.actionIndex = actionIndex;
        this.timeMs = timeMs;
        this.count = count;
        id = new int[count];
        tool = new int[count];
        x = new float[count];
        y = new float[count];
        pressure = new float[count];
        tilt = new float[count];
        orientation = new float[count];
    }

    /** The moments that the event holds, oldest first: a fast pen puts several into one. */
    static List<Motion> of(MotionEvent event) {
        int history = event.getHistorySize();
        List<Motion> moments = new ArrayList<>(history + 1);
        for (int h = 0; h <= history; h++) {
            boolean past = h < history;
            Motion motion = new Motion(event.getActionMasked(), event.getActionIndex(),
                    past ? event.getHistoricalEventTime(h) : event.getEventTime(),
                    event.getPointerCount());
            motion.flags = event.getFlags();
            motion.buttons = event.getButtonState();
            motion.source = event.getSource();
            motion.vscroll = event.getAxisValue(MotionEvent.AXIS_VSCROLL);
            motion.hscroll = event.getAxisValue(MotionEvent.AXIS_HSCROLL);
            for (int i = 0; i < motion.count; i++) {
                motion.id[i] = event.getPointerId(i);
                motion.tool[i] = event.getToolType(i);
                motion.x[i] = past ? event.getHistoricalX(i, h) : event.getX(i);
                motion.y[i] = past ? event.getHistoricalY(i, h) : event.getY(i);
                motion.pressure[i] = past ? event.getHistoricalPressure(i, h) : event.getPressure(i);
                motion.tilt[i] = past
                        ? event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, i, h)
                        : event.getAxisValue(MotionEvent.AXIS_TILT, i);
                motion.orientation[i] = past
                        ? event.getHistoricalOrientation(i, h)
                        : event.getOrientation(i);
            }
            moments.add(motion);
        }
        return moments;
    }
}
