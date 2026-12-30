"""Observe a running Preview test pattern. Never install, start, stop or alter ADB routes."""
import argparse
from functools import partial
import json
import math
from pathlib import Path
import runpy
import subprocess
import time
from urllib.parse import urlencode

api = partial(runpy.run_path(str(Path(__file__).with_name("check-host.py")))["api"], preview=True)

# Observation thresholds, not a claim about a physical outage or visible pixels.
BEFORE_SECONDS = 5
AFTER_SECONDS = 10
FRESH_SECONDS = 3
STABILITY_SECONDS = 30 * 60


class Measurements:
    """Integrate distinct Android samples, including reported zeroes and telemetry gaps."""

    def __init__(self, strict=False):
        self.strict = strict
        self.trace = None
        self.last = None
        self.initial_stamp = None
        self.uptime = None
        self.first = None
        self.last_seen = None
        self.count = 0
        self.frames = 0
        self.elapsed = 0
        self.max_gap = 0
        self.run = None
        self.disconnects = 0
        self.offline = False
        self.last_disconnect = None
        self.baseline = False
        self.motion_start = None
        self.motion_seconds = 0
        self.missing_reports = 0

    @property
    def interrupted(self):
        return self.disconnects > 0

    @property
    def recovered(self):
        return self.baseline and self.motion_seconds >= AFTER_SECONDS

    def reset_motion(self):
        self.motion_start = None
        self.motion_seconds = 0

    def observe(self, now, status, serial, geometry):
        if self.last_seen is not None and now - self.last_seen > FRESH_SECONDS:
            self.reset_motion()
        metrics = status.get("metrics") or {}
        sample = metrics.get("latest_client_metrics")
        connected = metrics.get("client_connected")
        identity = (status.get("target_serial"), status.get("stream_port", 0), status.get("run_id"))
        if self.run and identity != self.run:
            raise ValueError("session changed during measurement")
        # A newly created host core can reuse the serial, port and run_id=1
        # after a Stop or crash between polls.
        uptime = status.get("uptime")
        if uptime is not None:
            if self.uptime is not None and uptime < self.uptime:
                raise ValueError("host session uptime reset during measurement")
            self.uptime = uptime
        # A missing report cannot prove a disconnect. Repeated offline polls
        # are one outage and must not erase the evidence collected before it.
        if connected is False:
            if self.count and not self.offline:
                self.disconnects += 1
                self.last_disconnect = now
                self.baseline |= self.motion_seconds >= BEFORE_SECONDS
                self.reset_motion()
                self.offline = True
            return None
        if connected is not True or not sample:
            self.missing_reports += 1
            return None
        if identity[0] != serial or not 25002 <= identity[1] <= 25999 or not identity[2]:
            raise ValueError("telemetry belongs to another device or profile")
        config = status.get("effective_runtime_config") or {}
        if (config.get("size"), config.get("fps")) != geometry or config.get("capture_backend") != "benchmark_game":
            raise ValueError("expected the requested test pattern size and rate")
        stamp = sample["timestamp_ms"]
        fps = sample["present_fps"]
        trace = sample.get("trace_id")
        if type(stamp) is not int or stamp < 0:
            raise ValueError("invalid Android sample time")
        if self.strict and (type(trace) is not int or trace < 0):
            raise ValueError("missing Android trace ID")
        if not math.isfinite(fps) or fps < 0:
            raise ValueError("invalid presentation rate")
        if self.last is not None:
            if stamp == self.last:
                return None
            if self.strict and (trace >> 32 != self.trace >> 32 or trace != self.trace + 1):
                raise ValueError("Android connection changed or samples were skipped")
            if stamp < self.last:
                raise ValueError("Android sample clock moved backwards")
            dt = (stamp - self.last) / 1000
            self.max_gap = max(self.max_gap, dt, now - self.last_seen)
            self.elapsed = (stamp - self.initial_stamp) / 1000
            # A fresh sample cannot establish throughput for an unreported outage.
            if dt <= FRESH_SECONDS and now - self.last_seen <= FRESH_SECONDS:
                self.frames += dt * fps
            else:
                self.reset_motion()
        else:
            self.first = now
            self.initial_stamp = stamp
            self.run = identity
        self.offline = False
        if fps == 0:
            self.reset_motion()
        else:
            if self.motion_start is None:
                self.motion_start = now, stamp
            # Neither a cached report nor a burst of delayed Android reports
            # can fill a stability window on its own.
            since, initial_stamp = self.motion_start
            self.motion_seconds = min(now - since, (stamp - initial_stamp) / 1000)
        self.last = stamp
        self.trace = trace
        self.last_seen = now
        self.count += 1
        return sample

    def summary(self, now):
        if self.count < 2:
            raise ValueError("missing fresh Android samples")
        if now - self.last_seen > FRESH_SECONDS:
            self.reset_motion()
        return dict(samples=self.count, seconds=round(self.elapsed, 3),
                    android_present_fps=round(self.frames / self.elapsed, 3),
                    max_gap_seconds=round(max(self.max_gap, now - self.last_seen), 3),
                    last_sample_age_seconds=round(now - self.last_seen, 3),
                    missing_report_polls=self.missing_reports, disconnects=self.disconnects,
                    last_disconnect_seconds=(round(self.last_disconnect - self.first, 3)
                                             if self.interrupted else None),
                    stable_before_disconnect=self.baseline,
                    motion_seconds=round(self.motion_seconds, 3),
                    interrupted=self.interrupted, recovered=self.recovered)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True, help="exact serial shown by adb devices")
    parser.add_argument("--seconds", type=int, default=90)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--usb-1080p60", action="store_true", help="require a wired device and at least 58 FPS")
    mode.add_argument("--measure-1080p60", action="store_true",
                      help="measure 1080p60 on the selected link without awarding USB acceptance")
    parser.add_argument("--require-recovery", action="store_true",
                        help="require 5 s of motion, a client disconnect and 10 s of resumed motion")
    args = parser.parse_args()
    full_hd = args.usb_1080p60 or args.measure_1080p60
    if args.seconds < 5 or (full_hd and args.require_recovery):
        parser.error("use at least five seconds and measure throughput separately from recovery")
    if api(25001, "host-probe").get("windows_profile") != "winegui":
        raise RuntimeError("expected a WayBeam Preview host")
    serial = args.serial
    if args.usb_1080p60 and (":" in serial or "._adb" in serial or serial.startswith("emulator-")):
        parser.error("select the USB serial, not a wireless transport or emulator")
    sdk = int(subprocess.check_output(
        ["adb", "-s", serial, "shell", "getprop", "ro.build.version.sdk"], timeout=8, text=True))
    if full_hd and sdk < 34:
        parser.error("Android 14 or newer is required for the frame-rendered measurement")
    geometry = ("1920x1080", 60) if full_hd else ("1280x720", 30)
    route = "metrics?" + urlencode({"serial": serial})
    result = Measurements(strict=full_hd)
    start = time.monotonic()
    while True:
        status = api(25001, route)
        now = time.monotonic()
        sample = result.observe(now, status, serial, geometry)
        if sample:
            print(json.dumps(sample, allow_nan=False), flush=True)
        if result.first is None:
            if now - start > 20:
                raise RuntimeError("no client telemetry within 20 seconds")
        elif now - result.first >= args.seconds:
            # The observer's clock may cross 30 minutes just before Android
            # reports the final second. Wait briefly for that last sample.
            if (args.seconds < STABILITY_SECONDS or result.elapsed >= args.seconds
                    or now - result.first >= args.seconds + FRESH_SECONDS):
                break
        time.sleep(0.25)
    report = result.summary(now)
    report.update(android_api=sdk, stream_port=result.run[1], visual_confirmation="separate")
    if args.usb_1080p60:
        report["usb_test"] = "stability" if result.elapsed >= STABILITY_SECONDS else "quick"
    elif args.measure_1080p60:
        report["measurement"] = "1080p60"
    print(json.dumps(report), flush=True)
    if args.require_recovery:
        if not result.recovered:
            raise RuntimeError("expected stable motion before a client disconnect and after the last outage")
    elif args.seconds >= STABILITY_SECONDS and result.elapsed < args.seconds:
        raise RuntimeError("incomplete Android stability interval")
    elif (result.interrupted or max(result.max_gap, now - result.last_seen) > FRESH_SECONDS
          or result.elapsed < args.seconds - 2):
        raise RuntimeError("interrupted stream or incomplete telemetry")
    elif result.frames <= 0 or result.motion_seconds < min(BEFORE_SECONDS, args.seconds - 2):
        raise RuntimeError("missing sustained Android presentation at the end of the run")
    if args.usb_1080p60 and result.frames / result.elapsed < 58:
        raise RuntimeError("Android averaged less than 58 FPS")


if __name__ == "__main__":
    main()
