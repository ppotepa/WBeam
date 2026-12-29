package com.wbeam.startup;

import com.wbeam.ui.ErrorTextUtil;

public final class TransportProbeCallbacksFactory {
    public interface StateSink {
        void onStateChanged();
    }

    private TransportProbeCallbacksFactory() {
    }

    public static TransportProbeCoordinator.Callbacks create(final StateSink stateSink) {
        return new TransportProbeCoordinator.Callbacks() {
            @Override
            public String shortError(Exception e) {
                return ErrorTextUtil.shortError(e);
            }

            @Override
            public void onProbeStateChanged() {
                stateSink.onStateChanged();
            }
        };
    }
}
