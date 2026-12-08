#!/usr/bin/env python3
"""Private, view-only HyprDeck preview. Selected window or generated test source."""
import argparse
import hmac
import os
from pathlib import Path
import secrets
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

PAGE = b'''<!doctype html>
<meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>HyprDeck | Private workspace preview</title>
<style nonce="hyprdeck">body{background:#0c1622;color:#93effe;font:1rem system-ui;margin:1rem}img{width:min(100%,960px);display:block;border:1px solid #226274}</style>
<h1>HyprDeck workspace preview</h1><p id="status">Connecting to preview...</p>
<img alt="HyprDeck preview" hidden>
<script nonce="hyprdeck">
const token = location.hash.slice(1);
history.replaceState(null, "", "/");
const status = document.querySelector("#status");
const preview = document.querySelector("img");
async function frame() {
  let url;
  try {
    const response = await fetch("/frame", {
      headers: {"Authorization": "Bearer " + token}, cache: "no-store"
    });
    if (!response.ok) throw Error("Preview unavailable");
    url = URL.createObjectURL(await response.blob());
    const previous = preview.src;
    preview.src = url;
    if (previous.startsWith("blob:")) URL.revokeObjectURL(previous);
    preview.hidden = false;
    status.textContent = "Local preview | View only";
    setTimeout(frame, 120);
  } catch {
    if (url) URL.revokeObjectURL(url);
    if (preview.src.startsWith("blob:")) URL.revokeObjectURL(preview.src);
    preview.removeAttribute("src");
    preview.hidden = true;
    status.textContent = "Preview stopped, expired, or not authorized.";
  }
}
if (token) frame();
else status.textContent = "Open the private link printed by HyprDeck.";
</script>'''


class Frames:
    def __init__(self, source):
        import gi

        gi.require_version("Gst", "1.0")
        from gi.repository import Gst

        Gst.init(None)
        self.gst = Gst
        self.pipeline = None
        self.portal = None
        try:
            if source == "test-pattern":
                input_pipeline = "videotestsrc pattern=ball is-live=true"
            else:
                if Gst.ElementFactory.find("pipewiresrc") is None:
                    raise RuntimeError("Window capture requires GStreamer's pipewiresrc plugin.")
                from hyprdeck_portal_capture import WindowSession

                self.portal = WindowSession()
                fd, node = self.portal.open()
                input_pipeline = f"pipewiresrc fd={fd} path={node} ! videoconvert ! videoscale ! videorate"
            self.pipeline = Gst.parse_launch(
                input_pipeline + " ! video/x-raw,width=640,height=360,framerate=8/1 ! "
                "jpegenc quality=82 ! appsink name=frames max-buffers=1 drop=true sync=false"
            )
            self.sink = self.pipeline.get_by_name("frames")
            if self.pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
                raise RuntimeError("Capture pipeline did not start.")
        except BaseException:
            self.close()
            raise

    def frame(self):
        sample = self.sink.emit("try-pull-sample", self.gst.SECOND)
        if sample is None:
            return None
        buf = sample.get_buffer()
        if buf.get_size() > 2_000_000:
            return None
        return buf.extract_dup(0, buf.get_size())

    def close(self):
        if self.pipeline is not None:
            self.pipeline.set_state(self.gst.State.NULL)
        if self.portal is not None:
            self.portal.close()


class Viewer(HTTPServer):
    """Fixed IPv4 loopback, one request at a time; no input or capture endpoints."""

    def __init__(self, frames):
        self.frames = frames
        self.token = secrets.token_urlsafe(32)
        self.expired = threading.Event()
        self.last_frame_at = None
        super().__init__(("127.0.0.1", 0), Handler)
        self.host = f"127.0.0.1:{self.server_port}"


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(2)

    def log_message(self, *args):
        # Do not log preview links, headers, or viewer activity.
        pass

    def do_GET(self):
        if (self.headers.get_all("Host") != [self.server.host]
                or self.headers.get("Origin") not in (None, f"http://{self.server.host}")
                or self.headers.get("Sec-Fetch-Site") not in (None, "same-origin", "none")):
            self.reply(403, b"Not permitted.")
        elif self.server.expired.is_set():
            self.reply(410, b"Preview stopped.")
        elif self.path == "/":
            self.reply(200, PAGE, "text/html; charset=utf-8")
        elif self.path == "/frame":
            candidate = self.headers.get_all("Authorization") or []
            expected = f"Bearer {self.server.token}".encode()
            if (len(candidate) != 1
                    or not hmac.compare_digest(candidate[0].encode(), expected)):
                self.reply(403, b"Not permitted.")
                return
            image = self.server.frames.frame()
            if self.server.expired.is_set():
                self.reply(410, b"Preview stopped.")
            elif image is None:
                self.reply(503, b"No current frame.")
            else:
                self.server.last_frame_at = time.monotonic()
                self.reply(200, image, "image/jpeg")
        else:
            self.reply(404, b"Not found.")

    def reply(self, status, body, content_type="text/plain; charset=utf-8"):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Content-Security-Policy",
                         "default-src 'none'; script-src 'nonce-hyprdeck'; "
                         "style-src 'nonce-hyprdeck'; img-src blob:; "
                         "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True, choices=["test-pattern", "window", "virtual-workspace"],
                        help="window requires explicit portal selection (no monitor capture)")
    parser.add_argument("--seconds", type=int, choices=range(1, 901), metavar="1..900", default=300,
                        help="automatically stop after this many seconds (default: 300)")
    parser.add_argument("--dependency-root", type=Path, help="user-local Weston/PipeWire package bundle")
    parser.add_argument("--app", nargs=argparse.REMAINDER,
                        help="trusted /usr/bin program and arguments for virtual workspace; default is a demo")
    args = parser.parse_args()
    if args.source != "virtual-workspace" and (args.app is not None or args.dependency_root):
        parser.error("--app and --dependency-root require --source virtual-workspace")
    try:
        if args.source == "virtual-workspace":
            from hyprdeck_virtual_source import VirtualFrames

            data_home = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
            frames = VirtualFrames(args.dependency_root or data_home / "hyprdeck/virtual-runtime",
                                   args.app or [])
        else:
            frames = Frames(args.source)
    except Exception as exc:
        print(f"Preview could not start: {exc}", file=sys.stderr)
        return 1
    try:
        with Viewer(frames) as viewer:
            def stop():
                viewer.expired.set()
                viewer.shutdown()

            def monitor():
                now = time.monotonic()
                deadline = now + args.seconds
                while not viewer.expired.wait(.15):
                    now = time.monotonic()
                    idle = viewer.last_frame_at is not None and now - viewer.last_frame_at > 5
                    lost_source = args.source == "virtual-workspace" and frames.done.is_set()
                    if now >= deadline or (args.source == "virtual-workspace" and idle) or lost_source:
                        stop()
                        return

            timer = threading.Thread(target=monitor, daemon=True)
            timer.start()
            try:
                print(f"http://{viewer.host}/#{viewer.token}", flush=True)
                viewer.serve_forever(poll_interval=0.1)
            except KeyboardInterrupt:
                viewer.expired.set()
            finally:
                viewer.expired.set()
    finally:
        frames.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
