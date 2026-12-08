"""Preview only generated pixels; never invoke a real desktop portal."""
import http.client
import os
from pathlib import Path
import subprocess
import sys
import time
import signal
import unittest
from urllib.parse import urlsplit

from hyprdeck_portal_capture import WindowSession

CLI = Path(__file__).with_name("hyprdeck-workspace-view.py")


class PortalTests(unittest.TestCase):
    def test_only_one_confirmed_window(self):
        self.assertEqual(WindowSession.window_node([(55, {"source_type": 2})]), 55)
        for selection in [[], [(55, {})], [(55, {"source_type": 1})],
                          [(55, {"source_type": 2}), (56, {"source_type": 2})]]:
            with self.subTest(selection=selection), self.assertRaises(RuntimeError):
                WindowSession.window_node(selection)


class PreviewTests(unittest.TestCase):
    def test_generated_view_and_shutdown(self):
        with subprocess.Popen([sys.executable, str(CLI), "--source", "test-pattern", "--seconds", "4"],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as cli:
            try:
                line = cli.stdout.readline()
                if not line:
                    self.fail(cli.stderr.read())
                address = urlsplit(line.strip())
                self.assertEqual(address.hostname, "127.0.0.1")
                self.assertTrue(address.fragment)
                auth = {"Authorization": "Bearer " + address.fragment}

                def request(path, headers=None, method="GET"):
                    connection = http.client.HTTPConnection(address.hostname, address.port, timeout=3)
                    try:
                        connection.request(method, path, headers=headers or {})
                        r = connection.getresponse()
                        return r.status, r.headers, r.read()
                    finally:
                        connection.close()

                status, headers, body = request("/")
                self.assertEqual(status, 200)
                self.assertIn(b"View only", body)
                self.assertNotIn(address.fragment.encode(), body)
                self.assertEqual(headers["Cache-Control"], "no-store")
                self.assertIn("frame-ancestors 'none'", headers["Content-Security-Policy"])
                self.assertEqual(request("/frame")[0], 403)
                self.assertEqual(request("/frame", {"Authorization": "Bearer wrong"})[0], 403)
                self.assertEqual(request("/frame?" + address.fragment)[0], 404)
                self.assertEqual(request("/frame", {**auth, "Host": "other.example"})[0], 403)
                self.assertEqual(request("/frame", {**auth, "Origin": "http://other.example"})[0], 403)
                self.assertEqual(request("/frame", {**auth, "Sec-Fetch-Site": "cross-site"})[0], 403)
                self.assertEqual(request("/input", auth, "POST")[0], 501)
                status, headers, first = request("/frame", auth)
                self.assertEqual(status, 200)
                self.assertEqual(headers["Content-Type"], "image/jpeg")
                self.assertTrue(first.startswith(b"\xff\xd8") and first.endswith(b"\xff\xd9"))
                time.sleep(.3)
                status, _, second = request("/frame", auth)
                self.assertEqual(status, 200)
                self.assertNotEqual(first, second)
                self.assertEqual(cli.wait(timeout=7), 0)
                with self.assertRaises(ConnectionRefusedError):
                    request("/frame", auth)
            finally:
                if cli.poll() is None:
                    cli.terminate()
                    cli.wait(timeout=5)

    @unittest.skipUnless(os.environ.get("HYPRDECK_TEST_VIRTUAL_DEPS"), "opt-in isolated Weston fixture")
    def test_virtual_workspace_real_frames_then_idle_teardown(self):
        with subprocess.Popen([
            sys.executable, str(CLI), "--source", "virtual-workspace",
            "--dependency-root", os.environ["HYPRDECK_TEST_VIRTUAL_DEPS"],
            "--seconds", "20",
        ], stdout=subprocess.PIPE, text=True) as cli:
            try:
                address = urlsplit(cli.stdout.readline().strip())
                self.assertEqual(address.hostname, "127.0.0.1")
                self.assertTrue(address.fragment)

                def fetch(path, token=None):
                    c = http.client.HTTPConnection(address.hostname, address.port, timeout=4)
                    try:
                        headers = {"Authorization": "Bearer " + token} if token else {}
                        c.request("GET", path, headers=headers)
                        response = c.getresponse()
                        return response.status, response.read()
                    finally:
                        c.close()

                self.assertEqual(fetch("/frame")[0], 403)
                a_status, a = fetch("/frame", address.fragment)
                time.sleep(.4)
                b_status, b = fetch("/frame", address.fragment)
                self.assertEqual([a_status, b_status], [200, 200])
                self.assertTrue(a.startswith(b"\xff\xd8") and b.startswith(b"\xff\xd8"))
                self.assertNotEqual(a, b)
                self.assertEqual(cli.wait(timeout=8), 0)
                with self.assertRaises(ConnectionRefusedError):
                    fetch("/frame", address.fragment)
            finally:
                if cli.poll() is None:
                    cli.send_signal(signal.SIGINT)
                    cli.wait(timeout=6)

    def test_invalid_source_rejected_without_session(self):
        env = dict(os.environ)
        for name in ["WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"]:
            env.pop(name, None)
        result = subprocess.run([sys.executable, str(CLI), "--source", "monitor"],
                                capture_output=True, text=True, env=env, timeout=3)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
