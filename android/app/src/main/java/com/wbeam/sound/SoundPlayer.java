package com.wbeam.sound;

import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.media.MediaCodec;
import android.media.MediaFormat;
import android.os.Build;
import android.util.Log;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/**
 * Plays the computer's sound: Opus packets of 20 ms, 48 kHz stereo, as media, so that the volume
 * keys change it. A device without an Opus decoder stays silent.
 */
public final class SoundPlayer {
    private static final String TAG = "WBeamSound";
    private static final String MIME = "audio/opus";
    private static final int RATE = 48_000;
    private static final int BYTES_PER_MS = RATE / 1_000 * 4;
    /** What the audio output holds, unless the device needs more. */
    private static final int OUTPUT_MS = 60;
    /** After this silence from the computer the end of a sound is pushed out. */
    private static final long QUIET_AFTER_MS = 100L;
    /** After this much of it the output and the audio focus are given back. */
    private static final long REST_AFTER_MS = 2_000L;
    private static final int PRE_SKIP_SAMPLES = 312;
    private static final long SEEK_PRE_ROLL_NS = 80_000_000L;
    /** What the decoder is told about the stream, see RFC 7845. */
    private static final byte[] OPUS_HEAD = {'O', 'p', 'u', 's', 'H', 'e', 'a', 'd', 1, 2,
            PRE_SKIP_SAMPLES & 0xFF, PRE_SKIP_SAMPLES >> 8, (byte) 0x80, (byte) 0xBB, 0, 0, 0, 0, 0};

    private final AudioManager audio;
    private final AudioManager.OnAudioFocusChangeListener focus = change -> {
        if (change == AudioManager.AUDIOFOCUS_LOSS) {
            pause();
        }
    };
    /** Another app has taken the sound for good. */
    private boolean paused;
    private volatile boolean unavailable;
    private Thread thread;
    private PacketQueue queue;

    /** What plays the packets, so that the tests can listen. */
    interface Output {
        void start();
        void play(byte[] packet);
        /** The computer is quiet: nothing may be left waiting. */
        void drain();
        void rest();
    }

    public SoundPlayer(AudioManager audio) {
        this.audio = audio;
    }

    public synchronized void play(byte[] packet) {
        if (paused || unavailable) {
            return;
        }
        if (thread == null) {
            int bufferBytes = Math.max(OUTPUT_MS * BYTES_PER_MS, AudioTrack.getMinBufferSize(
                    RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT));
            PacketQueue next = new PacketQueue(bufferBytes / BYTES_PER_MS);
            queue = next;
            thread = new Thread(() -> run(next, bufferBytes), "wbeam-sound");
            thread.start();
        }
        queue.add(packet);
    }

    /** The app is in front again, so it may take the sound back. */
    public synchronized void resume() {
        paused = false;
    }

    public synchronized void stop() {
        if (thread != null) {
            thread.interrupt();
            thread = null;
        }
    }

    private synchronized void giveUpFocus() {
        // A newer thread may have asked for the focus again in the meantime.
        if (thread == null || thread == Thread.currentThread()) {
            audio.abandonAudioFocus(focus);
        }
    }

    private synchronized void pause() {
        paused = true;
        stop();
    }

    /** The output runs only while sound comes, and starts again before the next packet. */
    static void playFrom(PacketQueue packets, Output output, long restAfterMs) throws InterruptedException {
        boolean playing = false;
        boolean ended = true;
        long lastNs = 0L;
        while (!Thread.currentThread().isInterrupted()) {
            byte[] packet = packets.take(QUIET_AFTER_MS);
            if (packet != null) {
                if (!playing) {
                    output.start();
                    playing = true;
                }
                output.play(packet);
                ended = false;
                lastNs = System.nanoTime();
            } else if (!ended) {
                output.drain();
                ended = true;
            } else if (playing && System.nanoTime() - lastNs >= restAfterMs * 1_000_000L) {
                output.rest();
                playing = false;
            }
        }
    }

    private void run(PacketQueue packets, int bufferBytes) {
        MediaCodec decoder = null;
        AudioTrack track = null;
        try {
            decoder = openDecoder();
            track = openTrack(bufferBytes);
            playFrom(packets, output(decoder, track, bufferBytes), REST_AFTER_MS);
        } catch (InterruptedException stopped) {
            Thread.currentThread().interrupt();
        } catch (IOException | RuntimeException e) {
            Log.w(TAG, "no sound on this device: " + e);
            unavailable = true;
        } finally {
            if (track != null) {
                track.release();
                giveUpFocus();
            }
            if (decoder != null) {
                decoder.release();
            }
        }
    }

    @SuppressWarnings("deprecation")
    private Output output(MediaCodec decoder, AudioTrack track, int bufferBytes) {
        byte[] silence = new byte[bufferBytes];
        return new Output() {
            @Override
            public void start() {
                audio.requestAudioFocus(focus, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN);
                track.play();
            }

            @Override
            public void play(byte[] packet) {
                decode(decoder, track, packet);
            }

            @Override
            public void drain() {
                // The output starts only when it is full: without this a short beep would wait
                // there for the next sound.
                track.write(silence, 0, silence.length);
            }

            @Override
            public void rest() {
                track.pause();
                giveUpFocus();
            }
        };
    }

    private static void decode(MediaCodec decoder, AudioTrack track, byte[] packet) {
        int in = decoder.dequeueInputBuffer(20_000L);
        if (in >= 0) {
            ByteBuffer input = decoder.getInputBuffer(in);
            input.clear();
            input.put(packet);
            decoder.queueInputBuffer(in, 0, packet.length, 0L, 0);
        }
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        for (int out = decoder.dequeueOutputBuffer(info, 5_000L);
                out != MediaCodec.INFO_TRY_AGAIN_LATER;
                out = decoder.dequeueOutputBuffer(info, 0L)) {
            if (out >= 0) {
                byte[] samples = new byte[info.size];
                ByteBuffer output = decoder.getOutputBuffer(out);
                output.position(info.offset);
                output.get(samples);
                decoder.releaseOutputBuffer(out, false);
                track.write(samples, 0, samples.length);
            }
        }
    }

    private static MediaCodec openDecoder() throws IOException {
        MediaFormat format = MediaFormat.createAudioFormat(MIME, RATE, 2);
        format.setByteBuffer("csd-0", ByteBuffer.wrap(OPUS_HEAD));
        format.setByteBuffer("csd-1", nanos(PRE_SKIP_SAMPLES * 1_000_000_000L / RATE));
        format.setByteBuffer("csd-2", nanos(SEEK_PRE_ROLL_NS));
        MediaCodec decoder = MediaCodec.createDecoderByType(MIME);
        boolean started = false;
        try {
            decoder.configure(format, null, null, 0);
            decoder.start();
            started = true;
            return decoder;
        } finally {
            if (!started) {
                decoder.release();
            }
        }
    }

    private static ByteBuffer nanos(long value) {
        ByteBuffer out = ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(value);
        out.flip();
        return out;
    }

    private static AudioTrack openTrack(int bufferBytes) {
        AudioAttributes attributes = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                .build();
        AudioFormat format = new AudioFormat.Builder()
                .setSampleRate(RATE)
                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .build();
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            return new AudioTrack(attributes, format, bufferBytes, AudioTrack.MODE_STREAM,
                    AudioManager.AUDIO_SESSION_ID_GENERATE);
        }
        return new AudioTrack.Builder()
                .setAudioAttributes(attributes)
                .setAudioFormat(format)
                .setBufferSizeInBytes(bufferBytes)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build();
    }
}
