"""Run with python -B scripts/windows/test_android_metrics.py without a tablet."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import runpy
from types import SimpleNamespace
import unittest
from unittest.mock import patch

observer = runpy.run_path(str(Path(__file__).with_name("check-android.py")))
Measurements = observer["Measurements"]


class TelemetryTests(unittest.TestCase):
    def setUp(self):
        self.measure = Measurements()
        self.status = dict(target_serial="TEST01", stream_port=25005, run_id=7,
                           effective_runtime_config=dict(size="1920x1080", fps=60,
                                                         capture_backend="benchmark_game"))

    def sample(self, stamp, fps, seen=None, trace=None):
        self.status.update(metrics=dict(client_connected=fps is not None, latest_client_metrics=dict(
            present_fps=fps, recv_fps=100, timestamp_ms=stamp * 1000, trace_id=trace)))
        return self.measure.observe(stamp if seen is None else seen, self.status, "TEST01", ("1920x1080", 60))

    def test_android_time_weighted_including_zero(self):
        self.sample(0, 60)
        self.sample(2, 60)
        self.assertIsNone(self.sample(2, 60, seen=2.3))
        self.sample(3, 0)
        report = self.measure.summary(3)
        self.assertEqual(report["samples"], 3)
        self.assertEqual(report["android_present_fps"], 40)

    def test_recovery_requires_fresh_motion_on_both_clocks(self):
        for i in range(6):
            self.sample(i, 30)
        self.sample(6, None)
        self.sample(5, 30, seen=7)  # Cached before the disconnect.
        for i in range(8, 18):
            self.sample(i, 30)
            self.assertFalse(self.measure.recovered)
        self.sample(18, 30)
        self.assertTrue(self.measure.recovered)
        self.assertTrue(self.measure.summary(21)["recovered"])
        self.assertFalse(self.measure.summary(21.01)["recovered"])

    def test_rapid_replay_does_not_establish_motion(self):
        for i in range(20):
            self.sample(i, 30, seen=i / 10)
        self.sample(20, None, seen=2)
        for i in range(21, 35):
            self.sample(i, 30)
        self.assertFalse(self.measure.recovered)

    def test_missing_telemetry_does_not_count_as_throughput(self):
        self.sample(1, 60)
        self.sample(10, 60)
        report = self.measure.summary(10)
        self.assertEqual(report["max_gap_seconds"], 9)
        self.assertEqual(report["android_present_fps"], 0)

    def test_strict_rate_rejects_gaps_and_unobserved_reconnects(self):
        self.measure = Measurements(strict=True)
        self.sample(0, 60, trace=1 << 32)
        self.sample(1, 60, trace=(1 << 32) + 1)
        for trace in (None, (1 << 32) + 3, 2 << 32):
            with self.assertRaises(ValueError):
                self.sample(2, 60, trace=trace)

    def test_rejects_replaced_session_and_wrong_target(self):
        self.sample(0, 60)
        for key, value in (("run_id", 9), ("stream_port", 5002), ("stream_port", 25006),
                           ("target_serial", "TEST02")):
            original = self.status[key]
            self.status[key] = value
            with self.assertRaises(ValueError):
                self.sample(1, 60)
            self.status[key] = original
        self.status["effective_runtime_config"]["capture_backend"] = "windows"
        with self.assertRaises(ValueError):
            self.sample(1, 60)

    def test_reused_run_and_port_cannot_hide_a_host_uptime_reset(self):
        self.status["uptime"] = 42
        self.sample(1, 30)
        self.status["uptime"] = 1
        with self.assertRaisesRegex(ValueError, "uptime reset"):
            self.sample(2, 30)


class CommandTests(unittest.TestCase):
    """Run the actual command, with the clock, ADB SDK query and metrics API replaced."""

    def observe(self, timeline, *, recovery=True, usb=False, measure=False, seconds=90, passes=False):
        now = 0

        def advance(duration):
            nonlocal now
            now += duration

        def api(port, route):
            self.assertEqual(port, 25001)
            if route == "host-probe":
                return {"windows_profile": "winegui"}
            self.assertEqual(route, "metrics?serial=TEST01")
            i = int(now)
            value = timeline(i)
            if isinstance(value, tuple):
                i, value = value
            sample = (dict(present_fps=value, timestamp_ms=100000 + i * 1000, trace_id=(1 << 32) + i)
                      if type(value) is int else None)
            return dict(target_serial="TEST01", stream_port=25002, run_id=1,
                        effective_runtime_config=dict(size="1920x1080" if usb or measure else "1280x720",
                                                      fps=60 if usb or measure else 30, capture_backend="benchmark_game"),
                        metrics=dict(client_connected=value != "down", latest_client_metrics=sample))

        args = ["check-android.py", "--serial", "TEST01", "--seconds", str(seconds)]
        if recovery:
            args.append("--require-recovery")
        if usb:
            args.append("--usb-1080p60")
        if measure:
            args.append("--measure-1080p60")
        main = observer["main"]
        replacements = dict(api=api, time=SimpleNamespace(monotonic=lambda: now, sleep=advance),
                            subprocess=SimpleNamespace(check_output=lambda *a, **kw: "36"))
        output = StringIO()
        with patch.dict(main.__globals__, replacements), patch("sys.argv", args), redirect_stdout(output):
            if passes:
                main()
            else:
                with self.assertRaises(RuntimeError):
                    main()
        report = json.loads(output.getvalue().splitlines()[-1])
        self.assertEqual(report["recovered"], passes and recovery)
        return report

    def test_telemetry_loss_is_not_a_disconnect(self):
        for missing in (set(), {1}, {15}, set(range(15, 20))):
            with self.subTest(missing=missing):
                report = self.observe(lambda i: None if i in missing else 30)
                self.assertFalse(report["interrupted"])
                self.assertEqual(bool(report["missing_report_polls"]), bool(missing))

    def test_no_motion_before_disconnect(self):
        self.observe(lambda i: {0: 0, 2: 30}.get(i, "down"))
        self.observe(lambda i: 0 if i < 15 else "down" if i < 20 else 30)
        self.observe(lambda i: "down" if 5 <= i <= 8 else 30)

    def test_disconnect_requires_sustained_return(self):
        report = self.observe(lambda i: "down" if 15 <= i < 20 else 30, passes=True)
        self.assertEqual(report["disconnects"], 1)
        self.assertEqual(report["motion_seconds"], 70)
        self.observe(lambda i: "down" if 15 <= i < 20 else 30, seconds=29)
        self.observe(lambda i: "down" if 15 <= i < 20 else 30, seconds=30, passes=True)

    def test_later_failure_invalidates_earlier_recovery(self):
        self.observe(lambda i: {0: 30, 2: 30}.get(i, "down"))
        for tail in ("down", None, 0, (79, 30)):
            with self.subTest(tail=tail):
                self.observe(lambda i: "down" if 15 <= i < 20 else tail if i >= 80 else 30)
        self.observe(lambda i: "down" if 15 <= i < 20 or i == 90 else 30)
        report = self.observe(lambda i: "down" if 15 <= i < 20 or 50 <= i < 55 else 30, passes=True)
        self.assertEqual(report["disconnects"], 2)

    def test_zero_presentation_is_not_a_working_720p_stream(self):
        self.observe(lambda i: 0, recovery=False)
        self.observe(lambda i: 30 if i == 90 else 0, recovery=False)
        self.observe(lambda i: 30, recovery=False, passes=True)

    def test_stability_waits_for_the_last_client_second(self):
        def late(i):
            return (1799, 60) if i == 1800 else (i-1, 60) if i > 1800 else 60
        report = self.observe(late, recovery=False, usb=True, seconds=1800, passes=True)
        self.assertEqual(report["seconds"], 1800)
        self.assertEqual(report["usb_test"], "stability")
        self.observe(lambda i: (1799, 60) if i >= 1800 else 60,
                     recovery=False, usb=True, seconds=1800)

    def test_diagnostic_full_hd_run_cannot_claim_usb_acceptance(self):
        for fps in (55, 60):
            report = self.observe(lambda i: fps, recovery=False, measure=True, passes=True)
            self.assertNotIn("usb_test", report)
            self.assertEqual(report["measurement"], "1080p60")
            self.assertEqual(report["android_present_fps"], fps)

    def test_usb_rate_and_quick_check(self):
        for rate, seconds, passes in ((57, 1800, False), (58, 1800, True), (59, 5, True)):
            with self.subTest(rate=rate, seconds=seconds):
                report = self.observe(lambda i: rate, recovery=False, usb=True, seconds=seconds, passes=passes)
                self.assertEqual(report["android_present_fps"], rate)
                self.assertEqual(report["usb_test"], "quick" if seconds == 5 else "stability")


if __name__ == "__main__":
    unittest.main()
