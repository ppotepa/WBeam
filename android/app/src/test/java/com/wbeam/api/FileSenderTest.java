package com.wbeam.api;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

public class FileSenderTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";
    /** hex(HMAC-SHA256(KEY, "api")), the first half: what the service compares. */
    private static final String TOKEN = "dbe1375568caf4e28bce5dc482d57efc";

    private final byte[] content = new byte[200_000];
    private final List<Long> progress = new ArrayList<>();
    private FakeDaemon daemon;
    private SessionIdentity before;

    @Before public void aStreamingComputer() throws IOException {
        for (int i = 0; i < content.length; i++) {
            content[i] = (byte) (i * 7);
        }
        daemon = new FakeDaemon();
        daemon.fileBody = "{\"name\":\"a b (2).txt\"}";
        before = HostApiClient.getSessionIdentity();
        HostApiClient.base = daemon.url();
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002, KEY));
    }

    @After public void gone() throws IOException {
        daemon.close();
        HostApiClient.base = HostApiClient.API_BASE;
        HostApiClient.setSessionIdentity(before);
    }

    private FileSender.Result send(long length) {
        return FileSender.send(Arrays.asList(new FileSender.Item(
                        "a b.txt", length, () -> new ByteArrayInputStream(content))),
                (index, name, sent, total) -> progress.add(sent));
    }

    @Test(timeout = 10_000) public void aFileWhoseLengthNobodyKnowsArrivesWholeWithItsNameAndTheKey() {
        FileSender.Result result = send(-1);
        assertEquals(FileSender.Problem.NONE, result.problem);
        assertEquals("[a b (2).txt]", result.sent.toString());
        String request = daemon.requests.get(1);
        assertTrue(request, request.startsWith(
                "POST /v1/files?name=a%20b.txt&stream_port=5002&serial=TESTPAD1 "));
        assertTrue(request, request.contains("Authorization: Bearer " + TOKEN + "\n"));
        assertFalse(request, request.contains(KEY));
        assertArrayEquals(content, daemon.bodies.get(1));
        assertEquals(Long.valueOf(content.length), progress.get(progress.size() - 1));
    }

    @Test(timeout = 10_000) public void moreThanTwentyFilesForOneShareAreNotSent() {
        FileSender.Item item = new FileSender.Item("a.txt", content.length, () -> new ByteArrayInputStream(content));
        FileSender.Result result = FileSender.send(
                Collections.nCopies(21, item), (index, name, sent, total) -> true);
        assertEquals(FileSender.Problem.TOO_MANY, result.problem);
        assertEquals(0, daemon.requests.size());
        assertEquals(FileSender.Problem.NONE, FileSender.send(
                Collections.nCopies(20, item), (index, name, sent, total) -> true).problem);
    }

    @Test(timeout = 10_000) public void withoutARunningPictureNothingIsSent() {
        daemon.body = "{\"state\":\"IDLE\"}";
        assertEquals(FileSender.Problem.NO_PICTURE, send(content.length).problem);
        assertEquals(1, daemon.requests.size());
    }

    @Test(timeout = 10_000) public void aPictureStoppedMeanwhileIsSaidSo() {
        daemon.fileAnswer = "401 Unauthorized";
        assertEquals(FileSender.Problem.NO_PICTURE, send(content.length).problem);
    }

    @Test(timeout = 10_000) public void aComputerThatDoesNotWantFilesIsSaidSo() {
        daemon.fileAnswer = "403 Forbidden";
        assertEquals(FileSender.Problem.NOT_ALLOWED, send(content.length).problem);
        assertEquals("nothing of the file was sent", 0, daemon.bodies.get(1).length);
    }

    @Test(timeout = 10_000) public void aFileWhoseAppIsGoneIsNamed() {
        FileSender.Result result = FileSender.send(
                Arrays.asList(new FileSender.Item("gone.txt", 1, () -> null)),
                (index, name, sent, total) -> true);
        assertEquals(FileSender.Problem.UNREADABLE, result.problem);
    }

    @Test(timeout = 10_000) public void aFileThatCannotBeOpenedIsNamed() {
        FileSender.Result result = FileSender.send(Arrays.asList(new FileSender.Item("gone.txt", 1, () -> {
            throw new IOException("no such file");
        })), (index, name, sent, total) -> true);
        assertEquals(FileSender.Problem.UNREADABLE, result.problem);
        assertEquals("gone.txt", result.detail);
    }
}
