package com.wbeam.startup;

import com.wbeam.R;
import com.wbeam.startup.ConnectionScreen.Kind;
import com.wbeam.stream.H264TcpPlayer;

import org.junit.Before;
import org.junit.Test;
import org.w3c.dom.Element;
import org.w3c.dom.NodeList;

import java.io.File;
import java.util.HashMap;
import java.util.Map;

import javax.xml.parsers.DocumentBuilderFactory;

import static org.junit.Assert.*;

public class ConnectionScreenTest {
    private final LocalVideoState video = new LocalVideoState();
    private final ConnectionScreen.Input in = new ConnectionScreen.Input();

    @Before public void connectedAndIdle() {
        in.polled = true;
        in.reachable = true;
        in.daemonState = "IDLE";
        in.hostName = "workstation";
        in.video = video;
        in.nowMs = 1_000L;
    }

    private Kind kind() {
        return ConnectionScreen.resolve(in).kind;
    }

    private void daemon(String state) {
        in.daemonState = state;
        video.onDaemonState(state, in.nowMs);
    }

    @Test public void looksForTheComputerUntilThePollAnswers() {
        in.reachable = false;
        in.polled = false;
        assertEquals(Kind.LOOKING, kind());
        in.polled = true;
        assertEquals(Kind.NOT_FOUND, kind());
    }

    @Test public void aComputerOnTheCableWithoutAPictureIsNotCalledMissing() {
        in.reachable = false;
        in.cable = Kind.CABLE_WAITING;
        assertEquals(Kind.CABLE_WAITING, kind());
    }

    @Test public void someoneWithOnlyTheCableIsSentToTheReleasesPage() {
        in.versionsDiffer = true;
        assertEquals(Kind.VERSIONS_DIFFER, kind());
        in.byCable = true;
        assertEquals(Kind.VERSIONS_DIFFER_BY_CABLE, kind());
        assertEquals(R.string.screen_releases, kind().action);
    }

    @Test public void whatCannotProveTheKeyIsNotTakenForTheComputer() {
        daemon("STREAMING");
        video.onPlayerStatus(H264TcpPlayer.STATE_UNKNOWN_COMPUTER, "");
        video.onPlayerStatus("connecting", "");
        assertEquals(Kind.NOT_FOUND, kind());
        // The next picture comes from a computer that proved it.
        video.onPlayerStatus("streaming", "");
        assertEquals(Kind.HIDDEN, kind());
    }

    @Test public void onlyAMissingComputerIsTriedAgain() {
        for (Kind kind : Kind.values()) {
            assertEquals(kind.name(), kind == Kind.NOT_FOUND, kind.action == R.string.screen_try_again);
        }
    }

    @Test public void idleNamesTheComputer() {
        ConnectionScreen screen = ConnectionScreen.resolve(in);
        assertEquals(Kind.IDLE, screen.kind);
        assertEquals("workstation", screen.titleDetail);
    }

    @Test public void daemonStreamingAloneIsNotAPicture() {
        daemon("STARTING");
        assertEquals(Kind.STARTING, kind());
        daemon("STREAMING");
        video.onPlayerStatus("connecting", "receiving video, no picture yet");
        assertEquals(Kind.STARTING, kind());
        video.onPlayerStatus("streaming", "showing the picture");
        assertEquals(Kind.HIDDEN, kind());
    }

    @Test public void lostPictureIsReconnectingUntilTheSessionEnds() {
        daemon("STREAMING");
        video.onPlayerStatus("streaming", "");
        video.onPlayerStatus("error", "stream error: stream closed");
        assertEquals(Kind.RECONNECTING, kind());
        daemon("RECONNECTING");
        assertEquals(Kind.RECONNECTING, kind());
        daemon("IDLE");
        assertEquals(Kind.IDLE, kind());
        daemon("STARTING");
        assertEquals(Kind.STARTING, kind());
    }

    @Test public void missingPictureIsReportedAfterAWhile() {
        daemon("STREAMING");
        in.nowMs += ConnectionScreen.NO_PICTURE_AFTER_MS - 1L;
        daemon("STREAMING");
        assertEquals(Kind.STARTING, kind());
        in.nowMs += 1L;
        assertEquals(Kind.NO_PICTURE, kind());
        video.onPlayerStatus("streaming", "");
        assertEquals(Kind.HIDDEN, kind());
    }

    @Test public void waitingForAChoiceOnTheComputerIsNotAMissingPicture() {
        daemon("STARTING");
        in.nowMs += 10L * ConnectionScreen.NO_PICTURE_AFTER_MS;
        assertEquals(Kind.STARTING, kind());
    }

    @Test public void unsupportedCodecStaysUntilAPictureOrTheEnd() {
        daemon("STREAMING");
        video.onPlayerStatus(H264TcpPlayer.STATE_UNSUPPORTED_CODEC, "H.265");
        ConnectionScreen screen = ConnectionScreen.resolve(in);
        assertEquals(Kind.CODEC_UNSUPPORTED, screen.kind);
        assertEquals("H.265", screen.titleDetail);
        assertEquals("H.264", screen.textDetail);
        daemon("STARTING");
        video.onPlayerStatus("connecting", "");
        assertEquals(Kind.CODEC_UNSUPPORTED, kind());
        video.onPlayerStatus("streaming", "");
        assertEquals(Kind.HIDDEN, kind());
        video.onPlayerStatus(H264TcpPlayer.STATE_UNSUPPORTED_CODEC, "H.265");
        daemon("IDLE");
        assertEquals(Kind.IDLE, kind());
    }

    @Test public void aNewRunForgetsWhatCouldNotBePlayed() {
        daemon("STREAMING");
        video.onPlayerStatus(H264TcpPlayer.STATE_UNSUPPORTED_CODEC, "H.265");
        in.nowMs += ConnectionScreen.NO_PICTURE_AFTER_MS;
        video.onNewRun();
        daemon("STREAMING");
        // The wait for a picture starts over as well.
        assertEquals(Kind.STARTING, kind());
        in.nowMs += ConnectionScreen.NO_PICTURE_AFTER_MS;
        assertEquals(Kind.NO_PICTURE, kind());
    }

    @Test public void aPictureThatIsTooLargeIsNamed() {
        daemon("STREAMING");
        video.onPlayerStatus(H264TcpPlayer.STATE_UNSUPPORTED_CODEC, "2560 × 1600");
        ConnectionScreen screen = ConnectionScreen.resolve(in);
        assertEquals(Kind.SIZE_UNSUPPORTED, screen.kind);
        assertEquals("2560 × 1600", screen.titleDetail);
    }

    @Test public void differentVersionsAreReportedUnlessThereIsAPicture() {
        in.versionsDiffer = true;
        assertEquals(Kind.VERSIONS_DIFFER, kind());
        daemon("STREAMING");
        assertEquals(Kind.VERSIONS_DIFFER, kind());
        video.onPlayerStatus("streaming", "");
        assertEquals(Kind.HIDDEN, kind());
    }

    @Test public void hostErrorShowsTheDaemonsReason() {
        in.hostError = "Encoder failed.";
        ConnectionScreen screen = ConnectionScreen.resolve(in);
        assertEquals(Kind.HOST_ERROR, screen.kind);
        assertEquals("Encoder failed.", screen.textDetail);
        in.hostError = "";
        assertEquals(Kind.HOST_ERROR_UNKNOWN, kind());
        daemon("STARTING");
        assertEquals(Kind.STARTING, kind());
    }

    @Test public void pictureThatStillMovesWinsOverAnUnreachableApi() {
        video.onPlayerStatus("streaming", "");
        in.reachable = false;
        assertEquals(Kind.HIDDEN, kind());
    }

    private boolean screenOn() {
        return ConnectionScreen.keepsScreenOn(in);
    }

    @Test public void theScreenStaysOnOnlyWhileAPictureIsShownOrOnItsWay() {
        assertFalse("idle", screenOn());
        daemon("STARTING");
        assertTrue(screenOn());
        daemon("STREAMING");
        video.onPlayerStatus("streaming", "");
        assertTrue(screenOn());
        daemon("RECONNECTING");
        video.onPlayerStatus("error", "");
        assertTrue(screenOn());
        daemon("IDLE");
        assertFalse("after the stream ended", screenOn());
    }

    @Test public void aPictureThatStillMovesKeepsTheScreenOnWithoutTheApi() {
        in.reachable = false;
        in.daemonState = "DISCONNECTED";
        assertFalse(screenOn());
        video.onPlayerStatus("streaming", "");
        assertTrue(screenOn());
    }

    @Test public void aPictureThatCannotBePlayedLetsTheScreenSleep() {
        daemon("STREAMING");
        video.onPlayerStatus(H264TcpPlayer.STATE_UNSUPPORTED_CODEC, "H.265");
        assertFalse(screenOn());
    }

    /** Prints the final wording and checks the format arguments of every state. */
    @Test public void everyStateHasATitleAndASentence() throws Exception {
        Map<String, String> strings = new HashMap<>();
        NodeList nodes = DocumentBuilderFactory.newInstance().newDocumentBuilder()
                .parse(new File("src/main/res/values/strings.xml")).getElementsByTagName("string");
        for (int i = 0; i < nodes.getLength(); i++) {
            Element element = (Element) nodes.item(i);
            strings.put(element.getAttribute("name"), element.getTextContent().replace("\\'", "'"));
        }
        for (Kind kind : Kind.values()) {
            if (kind == Kind.HIDDEN) continue;
            String title = String.format(strings.get(name(kind.title)), "WayBeam", "<detail>");
            String text = String.format(strings.get(name(kind.text)), "WayBeam", "<detail>");
            System.out.println(kind + " | " + title + " | " + text);
            assertFalse(title.endsWith("."));
            assertTrue(text, text.endsWith("."));
        }
    }

    private static String name(int id) throws IllegalAccessException {
        for (java.lang.reflect.Field field : R.string.class.getFields()) {
            if (field.getInt(null) == id) return field.getName();
        }
        throw new AssertionError("no string with id " + id);
    }
}
