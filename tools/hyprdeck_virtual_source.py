"""Wayland workspace preview source: only JPEG bytes cross the sandbox."""
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys
import threading
import time

MAX_FRAME = 2_000_000
MAX_AGE = 2


class VirtualFrames:
    def __init__(self, root, app):
        root = Path(root).resolve(strict=True)
        required = ("usr/bin/weston", "usr/bin/weston-simple-shm",
                    "usr/lib/x86_64-linux-gnu/libweston-16/pipewire-backend.so",
                    "usr/lib/x86_64-linux-gnu/gstreamer-1.0/libgstpipewire.so")
        if any(not (root / p).is_file() for p in required):
            raise RuntimeError("Virtual preview needs a local Weston 16/PipeWire dependency bundle.")
        if root.stat().st_uid != os.getuid() or root.stat().st_mode & (stat.S_IWGRP | stat.S_IWOTH):
            raise RuntimeError("Dependency bundle must be owned by you and not writable by others.")
        if app and (Path(app[0]).parent != Path("/usr/bin")
                    or not os.access(app[0], os.X_OK) or not Path(app[0]).is_file()):
            raise RuntimeError("Choose a trusted application directly under /usr/bin.")
        self.process = subprocess.Popen(
            ["/usr/bin/bash", str(Path(__file__).with_name("hyprdeck-virtual-source.sh")),
             str(root), str(Path(__file__).resolve()), *app],
            stdout=subprocess.PIPE, stdin=subprocess.DEVNULL,
        )
        self.latest = None
        self.latest_time = 0
        self.done = threading.Event()
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self._read, name="virtual-view-frames", daemon=True)
        self.thread.start()
        try:
            deadline = time.monotonic() + 12
            while self.frame() is None:
                if self.done.wait(.06) or time.monotonic() >= deadline:
                    raise RuntimeError("No images arrived from the isolated Weston workspace.")
        except BaseException:
            self.close()
            raise

    def _read(self):
        try:
            while True:
                header = self.process.stdout.read(4)
                if len(header) != 4:
                    break
                size, = struct.unpack("!I", header)
                if not 4 <= size <= MAX_FRAME:
                    break
                data = self.process.stdout.read(size)
                if len(data) != size or data[:2] != b"\xff\xd8" or data[-2:] != b"\xff\xd9":
                    break
                with self.lock:
                    self.latest = data
                    self.latest_time = time.monotonic()
        finally:
            self.done.set()

    def frame(self):
        with self.lock:
            if self.done.is_set() or time.monotonic() - self.latest_time > MAX_AGE:
                return None
            return self.latest

    def close(self):
        self.done.set()
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=2)
        self.thread.join(timeout=2)
        self.process.stdout.close()
        with self.lock:
            self.latest = None


def encode():
    """Runs only inside the isolated compositor namespace."""
    if os.environ.get("WAYLAND_DISPLAY") != "hd-virtual-view" or not os.path.isdir("/opt/hd-deps"):
        raise RuntimeError("The frame encoder requires the private workspace namespace.")
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import Gst

    dumped = subprocess.check_output(["/usr/bin/pw-dump"], timeout=3)
    nodes = [
        obj["id"] for obj in json.loads(dumped)
        if obj["type"] == "PipeWire:Interface:Node"
        and obj["info"]["props"].get("node.name") == "weston.pipewire"
        and obj["info"]["props"].get("media.class") == "Stream/Output/Video"
    ]
    if len(nodes) != 1 or not isinstance(nodes[0], int) or nodes[0] < 1:
        raise RuntimeError("Expected one named virtual output; refusing to select another source.")
    Gst.init(None)
    pipeline = Gst.parse_launch(
        f"pipewiresrc path={nodes[0]} ! videoconvert ! videorate ! "
        "video/x-raw,framerate=8/1 ! jpegenc quality=82 ! "
        "appsink name=frames max-buffers=1 drop=true sync=false"
    )
    sink = pipeline.get_by_name("frames")
    if pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
        raise RuntimeError("Could not start private JPEG encoder.")
    try:
        while True:
            sample = sink.emit("try-pull-sample", 3 * Gst.SECOND)
            if sample is None:
                raise RuntimeError("No current frame from pinned output.")
            buf = sample.get_buffer()
            size = buf.get_size()
            if not 4 <= size <= MAX_FRAME:
                raise RuntimeError("Encoded frame exceeds limits.")
            sys.stdout.buffer.write(struct.pack("!I", size))
            sys.stdout.buffer.write(buf.extract_dup(0, size))
            sys.stdout.buffer.flush()
    except BrokenPipeError:
        return
    finally:
        pipeline.set_state(Gst.State.NULL)


if __name__ == "__main__":
    encode()
