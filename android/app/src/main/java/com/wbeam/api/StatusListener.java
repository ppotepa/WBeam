package com.wbeam.api;

import com.wbeam.ClientMetricsSample;

/** What the player reports, on its own threads. */
public interface StatusListener extends AuxSink {
    /** Player state or info changed. */
    /** {@code info} is a technical detail such as an address or an error, never a sentence. */
    void onStatus(String state, String info);

    /** The size of the pictures in the stream that just began. */
    void onVideoSize(int width, int height);

    /** One-second client metrics, for the bar and for /v1/client-metrics. */
    void onClientMetrics(ClientMetricsSample metrics);
}
