package com.wbeam.stream;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.StatusListener;

import org.junit.Test;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;

public class H264TcpPlayerTest {
    private static final class Silent implements StatusListener {
        @Override public void onStatus(String state, String info) {
        }

        @Override public void onVideoSize(int width, int height) {
        }

        @Override public void onClientMetrics(ClientMetricsSample metrics) {
        }
    }

    @Test(timeout = 10_000) public void theVideoComesFromTheStreamPortOfThisSession() throws IOException {
        SessionIdentity before = HostApiClient.getSessionIdentity();
        // A second device has another port than the first one's 5000.
        try (ServerSocket streamer = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
            streamer.setSoTimeout(5_000);
            HostApiClient.setSessionIdentity(
                    SessionIdentity.fromLaunch("TESTPAD1", streamer.getLocalPort(), null));
            H264TcpPlayer player = new H264TcpPlayer(null, new Silent());
            player.start();
            try {
                streamer.accept().close();
            } finally {
                player.stop();
            }
        } finally {
            HostApiClient.setSessionIdentity(before);
        }
    }
}
