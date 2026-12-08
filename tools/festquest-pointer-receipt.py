#!/usr/bin/env python3
"""Compare only opt-in FestQuest receipts with a bounded HyprDeck observation."""

import argparse
import json
import os
import re
import stat

PREFIX = b"FQ_POINTER_RECEIPT "
LIMIT = 256 * 1024
COUNTS = ("window_motion", "window_relative", "on_foot_motion", "vehicle_motion", "camera_motion")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def integer(value, minimum=0):
    require(type(value) is int and value >= minimum, "invalid counter or time")
    return value


def identity(run):
    nonce = run["session"]
    require(isinstance(nonce, str) and re.fullmatch("[0-9a-f]{32}", nonce), "invalid session nonce")
    return nonce, integer(run["pid"], 1), integer(run["start_ticks"], 1)


def parse_rows(data, prefix=b""):
    require(len(data) <= LIMIT, "receipt size limit exceeded")
    return [json.loads(line[len(prefix):]) for line in data.splitlines()
            if line and line.startswith(prefix)]


def evaluate(observer_data, game_data, require_native_wayland=False):
    observations = parse_rows(observer_data)
    require(2 <= len(observations) <= 241, "missing bounded observer data")
    target = identity(observations[0]["target"])
    times = []
    elapsed = []
    for row in observations:
        require(row["schema"] == 1 and identity(row["target"]) == target, "observer target changed")
        times.append(integer(row["epoch_ms"], 1))
        elapsed.append(integer(row["elapsed_ms"]))
        require(type(row["context"]["focused"]) is bool, "invalid observer context")
    require(0 < times[-1] - times[0] <= 60_000, "invalid observation duration")
    require(all(0 < b - a <= 1000 for a, b in zip(times, times[1:])), "observer has a sample gap")
    require(all(0 < b - a <= 1000 for a, b in zip(elapsed, elapsed[1:])), "observer clock gap")
    require(all(abs((t - times[0]) - (e - elapsed[0])) <= 25
                for t, e in zip(times, elapsed)), "observer clock changed during collection")

    records = parse_rows(game_data, PREFIX)
    require(2 <= len(records) <= 161 and records[0]["kind"] == "boot", "expected one app boot and samples")
    launch = records[0]
    game_driver = launch.get("driver")
    compositor_backends = {r["context"].get("xwayland") for r in observations}
    compositor_native = compositor_backends == {False}
    if require_native_wayland:
        require(game_driver == "Wayland" and compositor_native,
                "native Wayland required in both game and Hyprland")
        require(launch.get("embed_argv_hint") is False and launch.get("embed_wayland_socket_hint") is False,
                "embedded game or missing launch evidence")
    boot = integer(launch["epoch_ms"], 1)
    previous = boot
    windows = []
    for index, row in enumerate(records):
        run = row["run"]
        require(run["schema"] == 1 and identity(run) == target, "game receipt is from a different run")
        now = integer(row["epoch_ms"], 1)
        if index == 0:
            continue
        require(row["kind"] == "sample", "multiple or unknown application boots")
        age = integer(row["since_boot_ms"])
        duration = integer(row["counts"]["since_ms"])
        require(now >= previous and abs(now - boot - age) <= 100
                and abs(now - previous - duration) <= 100, "game clock changed during collection")
        previous = now
        counters = {name: integer(row["counts"][name]) for name in COUNTS}
        rochester = row["state"]["rochester"]
        require(type(rochester) is bool, "invalid game state")
        start = now - duration
        if duration == 0 or start < max(times[0], boot) or now > times[-1] or not rochester:
            continue  # Never assign counters accrued outside the observer window.
        windows.append({"offset_ms": start - times[0], "duration_ms": duration,
                        "compositor_focus_samples": sum(
                            r["context"]["focused"] for t, r in zip(times, observations) if start <= t <= now
                        ), **counters})
    require(windows, "no complete Rochester game sample within observer time window")
    return {"outcome": "game_reports_camera_moved" if any(w["camera_motion"] for w in windows)
            else "no_camera_motion_reported", "windows": windows,
            "game_driver": game_driver, "compositor_native_wayland": compositor_native,
            "input_delivery_independently_proven": False}


def read_private(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and info.st_mode & 0o077 == 0, "input must be an owner-only regular file")
        return file.read(LIMIT + 1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observer_jsonl")
    parser.add_argument("filtered_app_receipts")
    parser.add_argument("--require-native-wayland", action="store_true")
    args = parser.parse_args()
    try:
        output = evaluate(read_private(args.observer_jsonl), read_private(args.filtered_app_receipts),
                          require_native_wayland=args.require_native_wayland)
    except (OSError, ValueError, TypeError, KeyError) as error:
        # Only print our predefined validation messages; don't echo input.
        parser.exit(2, f"Unverified: {str(error) if type(error) is ValueError else 'unreadable or invalid receipt'}\n")
    print(json.dumps(output, separators=(",", ":")))
