import importlib.util
import re
import socket
import struct
import threading
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "stream_client.py"
spec = importlib.util.spec_from_file_location("stream_client", SCRIPT)
stream_client = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stream_client)

HELLO = struct.pack(">4sBBHQHHHH", b"WBS1", 2, 0, 24, 7, 2560, 1600, 60, 0)


def frame(payload: bytes, key: bool = False, seq: int = 0) -> bytes:
    return struct.pack(">4sBBIQI", b"WBTP", 1, stream_client.KEYFRAME if key else 0, seq, 0, len(payload)) + payload


def serve(data: bytes):
    """Send the bytes to one client in small pieces, then close."""
    server = socket.create_server(("127.0.0.1", 0))

    def work():
        conn, _ = server.accept()
        with conn, server:
            for i in range(0, len(data), 7):
                conn.sendall(data[i:i + 7])

    threading.Thread(target=work, daemon=True).start()
    return server.getsockname()[1]


class StreamClientTests(unittest.TestCase):
    def test_keyframe_flag_matches_the_protocol(self):
        source = SCRIPT.parents[2] / "shared/protocol/rust/crates/wbtp-core/src/lib.rs"
        value = re.search(r"KEYFRAME: u8 = 0b([01_]+);", source.read_text(encoding="utf-8")).group(1)
        self.assertEqual(stream_client.KEYFRAME, int(value.replace("_", ""), 2))

    def test_a_greeting_without_frames_is_not_a_picture(self):
        stats = stream_client.run(serve(HELLO), 0.6)
        self.assertTrue(stats["hello"])
        self.assertEqual((stats["frames"], stats["keyframes"]), (0, 0))
        self.assertGreater(stats["bytes_read"], 0)

    def test_frames_and_size_are_counted(self):
        stats = stream_client.run(serve(HELLO + frame(b"k" * 50, True) + frame(b"p" * 20, seq=1)), 0.6)
        self.assertEqual((stats["frames"], stats["keyframes"]), (2, 1))
        self.assertEqual((stats["width"], stats["height"], stats["fps"]), (2560, 1600, 60))

    def test_a_lost_frame_boundary_is_reported(self):
        stats = stream_client.run(serve(HELLO + frame(b"k", True) + b"x" * 40), 0.6)
        self.assertEqual(stats["frames"], 1)
        self.assertIn("lost the frame boundary", stats["last_error"])


if __name__ == "__main__":
    unittest.main()
