import copy
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("adapter", Path(__file__).with_name("festquest-pointer-receipt.py"))
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


class PointerReceipt(unittest.TestCase):
    def setUp(self):
        target = {"session": "a" * 32, "pid": 44, "start_ticks": 19500}
        self.obs = [{"schema": 1, "target": target, "epoch_ms": 50_000 + i,
                     "elapsed_ms": i, "context": {"focused": True}} for i in range(0, 10_001, 250)]
        run = {"schema": 1, **target}
        self.app = [
            {"kind": "boot", "run": run, "epoch_ms": 49_500},
            {"kind": "sample", "run": dict(run), "epoch_ms": 55_000, "state": {"rochester": True},
             "counts": {"since_ms": 4800, "window_motion": 20, "window_relative": 18,
                        "on_foot_motion": 18, "vehicle_motion": 0, "camera_motion": 17}},
        ]

    def run_eval(self):
        obs = b"\n".join(json.dumps(row).encode() for row in self.obs)
        game = b"\n".join(adapter.PREFIX + json.dumps(row).encode() for row in self.app)
        return adapter.evaluate(obs, game)

    def test_movement_correlates_but_is_not_attestation(self):
        result = self.run_eval()
        self.assertEqual(result["outcome"], "game_reports_camera_moved")
        self.assertFalse(result["input_delivery_independently_proven"])

    def test_focused_but_no_application_motion(self):
        self.app[1]["counts"]["camera_motion"] = 0
        self.assertEqual(self.run_eval()["outcome"], "no_camera_motion_reported")

    def test_rejects_wrong_pid_reused_pid_or_wrong_nonce(self):
        before = copy.deepcopy(self.app)
        for key, value in (("pid", 45), ("start_ticks", 19600), ("session", "b" * 32)):
            self.app = copy.deepcopy(before)
            self.app[1]["run"][key] = value
            with self.assertRaisesRegex(ValueError, "different run"):
                self.run_eval()

    def test_rejects_partial_and_late_or_other_map_motion(self):
        self.app[1]["counts"]["since_ms"] = 5001
        with self.assertRaisesRegex(ValueError, "no complete Rochester"):
            self.run_eval()
        self.app[1]["epoch_ms"] = 60_001
        with self.assertRaisesRegex(ValueError, "no complete Rochester"):
            self.run_eval()
        self.app[1]["epoch_ms"] = 59_999
        self.app[1]["state"]["rochester"] = False
        with self.assertRaisesRegex(ValueError, "no complete Rochester"):
            self.run_eval()

    def test_rejects_gaps_mixed_boots_and_clock_change(self):
        before = self.obs.copy()
        del self.obs[3:12]
        with self.assertRaisesRegex(ValueError, "sample gap"):
            self.run_eval()
        self.obs = before
        self.obs[-1]["epoch_ms"] += 100
        with self.assertRaisesRegex(ValueError, "clock changed"):
            self.run_eval()
        self.obs[-1]["epoch_ms"] -= 100
        self.app[1]["kind"] = "boot"
        with self.assertRaisesRegex(ValueError, "multiple"):
            self.run_eval()


if __name__ == "__main__":
    unittest.main()
