import copy
import json
import pathlib
import tempfile
import unittest
from unittest import mock

import suite


class SuiteTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root_path = pathlib.Path(self.temporary.name) / "runs"
        self.root = suite.SuiteRoot(self.root_path, create=True)
        self.addCleanup(self.root.close)
        self.manifest = {
            "artifact_role": "candidate",
            "artifact": {"version_output": "candidate-revision", "path": "client", "sha256": "a" * 64},
        }
        self.identities = {"runner": "b" * 64, "manifest": "c" * 64, "artifact": "a" * 64}
        self.manifest_file = pathlib.Path(self.temporary.name) / "manifest.json"
        self.manifest_file.write_text(json.dumps(self.manifest))

    def test_candidate_binding_changes_only_artifact_identity(self):
        template = suite.EXAMPLES / "client-stream-unmute.json"
        original = json.loads(template.read_text())
        bound = suite.bind_case(template, self.manifest, "c" * 64, "d" * 64, "test-attempt")
        restored = copy.deepcopy(bound)
        for field in ("attempt_id", "artifact", "environment"):
            restored[field] = original[field]
        restored["actors"][0]["implementation"] = original["actors"][0]["implementation"]
        for actual, expected in zip(
            [restored["fixtures"][0]["request"]] + [e["request"] for e in restored["fixtures"][0]["subsequent"]],
            [original["fixtures"][0]["request"]] + [e["request"] for e in original["fixtures"][0]["subsequent"]],
        ):
            actual_body = json.loads(actual["body"])
            expected_body = json.loads(expected["body"])
            self.assertEqual(actual_body["gitHash"], "candidate-revision")
            actual_body["gitHash"] = expected_body["gitHash"]
            self.assertEqual(actual_body, expected_body)
            actual["body"] = expected["body"]
        self.assertEqual(restored, original)
        self.assertEqual(bound["artifact"]["role"], "candidate")
        self.assertEqual(bound["actors"][0]["implementation"]["manifest_sha256"], "c" * 64)

    def test_pins_reject_changed_case_or_reference(self):
        pinned = json.loads((pathlib.Path(suite.__file__).parent / "reference.json").read_text())
        suite.validate_pins(pinned, self.manifest, self.identities, pinned["image_sha256"], ["client-stream"])
        pinned["case_sha256"]["client-stream"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "case template changed"):
            suite.validate_pins(pinned, self.manifest, self.identities, pinned["image_sha256"], ["client-stream"])
        pinned = json.loads((pathlib.Path(suite.__file__).parent / "reference.json").read_text())
        reference = copy.deepcopy(self.manifest)
        reference["artifact_role"] = "reference"
        with self.assertRaisesRegex(ValueError, "frozen reference"):
            suite.validate_pins(pinned, reference, self.identities, pinned["image_sha256"], ["client-stream"])
        with self.assertRaisesRegex(ValueError, "image differs"):
            suite.validate_pins(pinned, self.manifest, self.identities, "0" * 64, ["client-stream"])

    def test_retention_prunes_only_old_completed_failures(self):
        case = self.root_path / "failures" / "client-stream"
        case.mkdir()
        for index in range(5):
            attempt = f"20261130T15000{index}000000Z-{index:012x}"
            directory = case / attempt
            directory.mkdir()
            suite.write_json(directory / "suite-result.json", {
                "suite_outcome": "failed", "case_id": case.name, "attempt_id": attempt,
                "completed_utc": f"2026-11-30T15:00:0{index}+00:00",
            })
        active = self.root_path / "active" / "client-stream" / "still-running"
        active.mkdir(parents=True)
        with self.assertRaisesRegex(ValueError, "root lock"):
            suite.SuiteRoot(self.root_path, create=False)
        self.root.close()
        self.assertEqual(suite.prune(mock.Mock(root=self.root_path, keep=3)), 0)
        self.assertEqual(len(list(case.iterdir())), 3)
        self.assertTrue(active.is_dir())
        self.assertFalse((case / "20261130T150000000000Z-000000000000").exists())

    def test_success_is_compact_and_failed_run_retains_evidence(self):
        def fake_runner(argv, **kwargs):
            output = pathlib.Path(argv[3])
            output.mkdir()
            (output / "worker").mkdir()
            (output / "worker" / "worker-events.jsonl").write_text(
                json.dumps({"event_type": "stream_verified", "details": {"udp": {"baseline_packets": 900}}}) + "\n"
            )
            result = {"outcome": {"code": "passed", "reason": "matched"}, "cleanup": {"status": "verified"}}
            (output / "journal.jsonl").write_text(json.dumps({"event_seq": 1, "event_type": "terminal_result", "details": result}) + "\n")
            return mock.Mock(returncode=0)

        with mock.patch.object(suite.subprocess, "run", side_effect=fake_runner), mock.patch.object(
            suite.verify, "verify", return_value={"window_packets": [900, 600]}
        ):
            passed, clean = suite.run_case(self.root, "client-stream", pathlib.Path("/runner"),
                                           self.manifest_file, pathlib.Path("/client"),
                                           self.manifest, "d" * 64, self.identities)
        self.assertTrue(passed and clean)
        summaries = list((self.root_path / "summaries" / "client-stream").iterdir())
        self.assertEqual(len(summaries), 1)
        result = json.loads(summaries[0].read_text())
        self.assertEqual(result["measured"]["window_packets"], [900, 600])
        self.assertEqual(result["observations"][0]["details"]["udp"]["baseline_packets"], 900)
        self.assertFalse(list((self.root_path / "active" / "client-stream").iterdir()))

        with mock.patch.object(suite.subprocess, "run", side_effect=fake_runner), mock.patch.object(
            suite.verify, "verify", side_effect=AssertionError("corrupt packet")
        ):
            passed, clean = suite.run_case(self.root, "client-stream", pathlib.Path("/runner"),
                                           self.manifest_file, pathlib.Path("/client"),
                                           self.manifest, "d" * 64, self.identities)
        self.assertFalse(passed)
        self.assertTrue(clean)
        failure = next((self.root_path / "failures" / "client-stream").iterdir())
        self.assertTrue((failure / "verify.py").is_file())
        self.assertTrue((failure / "manifest.json").is_file())
        self.assertTrue((failure / "output" / "journal.jsonl").is_file())
        self.assertIn("corrupt packet", (failure / "verification-error.txt").read_text())

    def test_missing_terminal_preserves_active_run(self):
        def failed_runner(argv, **kwargs):
            pathlib.Path(argv[3]).mkdir()
            return mock.Mock(returncode=1)
        with mock.patch.object(suite.subprocess, "run", side_effect=failed_runner):
            with self.assertRaisesRegex(ValueError, "preserved active run"):
                suite.run_case(self.root, "client-stream", pathlib.Path("/runner"),
                               self.manifest_file, pathlib.Path("/client"),
                               self.manifest, "d" * 64, self.identities)
        self.assertEqual(len(list((self.root_path / "active" / "client-stream").iterdir())), 1)
        self.assertFalse(list((self.root_path / "failures").iterdir()))
        with self.assertRaisesRegex(ValueError, "unfinished attempts"):
            suite.ensure_no_active(self.root)

    def test_runner_failure_retains_complete_attempt(self):
        def behavior_mismatch(argv, **kwargs):
            output = pathlib.Path(argv[3])
            output.mkdir()
            (output / "failure.txt").write_text("wrong command")
            result = {"outcome": {"code": "behavior_mismatch", "reason": "wrong command"},
                      "cleanup": {"status": "verified"}}
            (output / "journal.jsonl").write_text(json.dumps({"event_seq": 1, "event_type": "terminal_result", "details": result}) + "\n")
            return mock.Mock(returncode=1)
        with mock.patch.object(suite.subprocess, "run", side_effect=behavior_mismatch):
            passed, clean = suite.run_case(self.root, "client-stream", pathlib.Path("/runner"),
                                           self.manifest_file, pathlib.Path("/client"),
                                           self.manifest, "d" * 64, self.identities)
        self.assertFalse(passed)
        self.assertTrue(clean)
        failure = next((self.root_path / "failures" / "client-stream").iterdir())
        record = json.loads((failure / "suite-result.json").read_text())
        self.assertEqual(record["terminal"]["outcome"]["reason"], "wrong command")
        for path in ("input.json", "manifest.json", "reference.json", "verify.py", "runner.stderr", "output/failure.txt"):
            self.assertTrue((failure / path).is_file())

    def test_unverified_cleanup_preserves_active_run(self):
        def failed_cleanup(argv, **kwargs):
            output = pathlib.Path(argv[3])
            output.mkdir()
            result = {"outcome": {"code": "cleanup_failure", "reason": "container remains"},
                      "cleanup": {"status": "failed", "reason": "container remains"}}
            (output / "journal.jsonl").write_text(json.dumps({"event_seq": 1, "event_type": "terminal_result", "details": result}) + "\n")
            return mock.Mock(returncode=1)
        with mock.patch.object(suite.subprocess, "run", side_effect=failed_cleanup):
            with self.assertRaisesRegex(ValueError, "cleanup was not verified"):
                suite.run_case(self.root, "client-stream", pathlib.Path("/runner"),
                               self.manifest_file, pathlib.Path("/client"),
                               self.manifest, "d" * 64, self.identities)
        active = next((self.root_path / "active" / "client-stream").iterdir())
        self.assertTrue((active / "suite-result.json").is_file())
        self.assertFalse(list((self.root_path / "failures").iterdir()))

    def test_prune_refuses_symlinked_attempt(self):
        case = self.root_path / "failures" / "client-stream"
        case.mkdir()
        target = pathlib.Path(self.temporary.name) / "outside"
        target.mkdir()
        (case / "20261130T150000000000Z-000000000000").symlink_to(target)
        self.root.close()
        with self.assertRaisesRegex(ValueError, "safe directory"):
            suite.prune(mock.Mock(root=self.root_path, keep=0))
        self.assertTrue(target.is_dir())


if __name__ == "__main__":
    unittest.main()
