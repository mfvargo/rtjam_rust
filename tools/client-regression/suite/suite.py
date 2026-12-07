#!/usr/bin/env python3
"""Run the bounded functional reference cases and explicitly prune failures."""

import argparse
import datetime
import fcntl
import hashlib
import json
import os
import pathlib
import re
import shutil
import stat
import subprocess
import sys
import traceback
import uuid

import verify

CASES = (
    "client-stream",
    "client-stream-right-mute",
    "client-stream-unmute",
    "client-metronome-status",
    "client-stream-interruption",
)
EXAMPLES = pathlib.Path(__file__).resolve().parent.parent / "runner" / "examples"
MARKER = "rtjam-functional-suite-v1\n"
ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]*$")
ATTEMPT = re.compile(r"^\d{8}T\d{12}Z-[0-9a-f]{12}$")
DIGEST = re.compile(r"^[0-9a-f]{64}$")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def write_json(path, value):
    with path.open("x", encoding="utf-8") as stream:
        json.dump(value, stream, indent=2)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    sync_directory(path.parent)


def checked_directory(path):
    if path.is_symlink() or not path.is_dir():
        raise ValueError(f"not a safe directory: {path}")
    return path


class SuiteRoot:
    def __init__(self, path, create):
        self.path = pathlib.Path(path).absolute()
        if self.path.is_symlink():
            raise ValueError("suite root must not be a symlink")
        if create and not self.path.exists():
            self.path.mkdir(mode=0o700, parents=True)
        checked_directory(self.path)
        metadata = self.path.stat()
        if metadata.st_uid != os.geteuid() or stat.S_IMODE(metadata.st_mode) & 0o077:
            raise ValueError("suite root must be owned by the current user and private")
        marker = self.path / ".rtjam-suite"
        if create and not marker.exists():
            if any(self.path.iterdir()):
                raise ValueError("new suite root must be empty")
            with marker.open("x", encoding="ascii") as stream:
                stream.write(MARKER)
        if marker.is_symlink() or marker.read_text(encoding="ascii") != MARKER:
            raise ValueError("suite root marker is missing or invalid")
        fd = os.open(self.path / ".lock", os.O_RDWR | os.O_CREAT | os.O_CLOEXEC | os.O_NOFOLLOW, 0o600)
        self.lock = os.fdopen(fd, "a+")
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            self.lock.close()
            raise ValueError("another suite or prune operation holds the root lock")
        for name in ("active", "failures", "summaries"):
            directory = self.path / name
            directory.mkdir(exist_ok=True)
            checked_directory(directory)

    def close(self):
        self.lock.close()


def bind_case(template, manifest, manifest_sha, image, attempt):
    case = json.loads(template.read_text())
    version = manifest["artifact"]["version_output"]
    role = manifest["artifact_role"]
    if role not in ("reference", "candidate") or not isinstance(version, str) or not version.strip() or "\n" in version:
        raise ValueError("manifest must declare reference/candidate role and a single-line artifact version")
    case["attempt_id"] = attempt
    case["environment"]["image_sha256"] = image
    case["artifact"] = {"role": role, "manifest_sha256": manifest_sha}
    actors = [actor for actor in case["actors"] if actor["implementation"]["kind"] == "rtjam_sound"]
    if len(actors) != 1:
        raise ValueError("expected exactly one rtjam_sound actor")
    actors[0]["implementation"]["manifest_sha256"] = manifest_sha
    http = [fixture for fixture in case["fixtures"] if fixture["kind"] == "http"]
    if len(http) != 1:
        raise ValueError("expected exactly one HTTP fixture")
    requests = [http[0]["request"]] + [item["request"] for item in http[0].get("subsequent", [])]
    for request in requests:
        if request.get("body_match") != "json":
            raise ValueError("identity binding requires JSON request matching")
        body = json.loads(request["body"])
        if not isinstance(body.get("gitHash"), str):
            raise ValueError("HTTP request lacks artifact gitHash identity")
        body["gitHash"] = version
        request["body"] = json.dumps(body, separators=(",", ":"))
    return case


def validate_pins(pinned, manifest, identities, image, names):
    if pinned["schema_version"] != 1 or set(pinned["case_sha256"]) != set(CASES):
        raise ValueError("unsupported or incomplete reference suite definition")
    for name in names:
        if digest(EXAMPLES / f"{name}.json") != pinned["case_sha256"][name]:
            raise ValueError(f"case template changed: {name}")
    if image != pinned["image_sha256"]:
        raise ValueError("image differs from the frozen reference suite")
    role = manifest["artifact_role"]
    if role not in ("reference", "candidate"):
        raise ValueError("unsupported artifact role")
    if role == "reference" and (
        identities["artifact"] != pinned["client_sha256"]
        or identities["manifest"] != pinned["manifest_sha256"]
        or manifest["artifact"]["version_output"] != pinned["client_git_version"]
    ):
        raise ValueError("artifact or manifest differs from the frozen reference")


def terminal(output):
    records = [json.loads(line) for line in (output / "journal.jsonl").read_text().splitlines()]
    if not records or records[-1]["event_type"] != "terminal_result":
        raise ValueError("runner did not persist a terminal journal result")
    if [record["event_seq"] for record in records] != list(range(1, len(records) + 1)):
        raise ValueError("runner journal sequence is incomplete")
    return records[-1]["details"]


def ensure_no_active(root):
    for case in (root.path / "active").iterdir():
        checked_directory(case)
        if any(case.iterdir()):
            raise ValueError(f"unfinished attempts require inspection before another run: {case}")


def run_case(root, case_name, runner, manifest_path, artifact_path, manifest, image, identities):
    attempt = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ-") + uuid.uuid4().hex[:12]
    parent = root.path / "active" / case_name
    parent.mkdir(exist_ok=True)
    checked_directory(parent)
    work = parent / attempt
    work.mkdir()
    case = bind_case(EXAMPLES / f"{case_name}.json", manifest, identities["manifest"], image, attempt)
    write_json(work / "input.json", case)
    shutil.copyfile(pathlib.Path(verify.__file__), work / "verify.py")
    shutil.copyfile(manifest_path, work / "manifest.json")
    shutil.copyfile(pathlib.Path(__file__).parent / "reference.json", work / "reference.json")
    output = work / "output"
    with (work / "runner.stdout").open("xb") as stdout, (work / "runner.stderr").open("xb") as stderr:
        result = subprocess.run(
            [str(runner), "client-probe", str(work / "input.json"), str(output),
             str(manifest_path), str(artifact_path)],
            stdout=stdout, stderr=stderr, check=False,
        )
    try:
        outcome = terminal(output)
    except (OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        raise ValueError(f"{case_name} has no reliable terminal result; preserved active run {work}: {error}") from error
    passed = outcome["outcome"]["code"] == "passed" and outcome["cleanup"]["status"] == "verified"
    measured = None
    verification_error = None
    if passed and result.returncode == 0:
        try:
            measured = verify.verify(output, identities["runner"], identities["artifact"], identities["manifest"], image)
        except (AssertionError, OSError, ValueError, KeyError, IndexError, TypeError) as error:
            verification_error = f"{type(error).__name__}: {error}\n{traceback.format_exc()}"
            (work / "verification-error.txt").write_text(verification_error, encoding="utf-8")
    elif passed or result.returncode == 0:
        verification_error = f"runner exit {result.returncode} disagrees with terminal result"
        (work / "verification-error.txt").write_text(verification_error, encoding="utf-8")
    passed = passed and result.returncode == 0 and verification_error is None
    observations = []
    events_path = output / "worker" / "worker-events.jsonl"
    if passed:
        for line in events_path.read_text().splitlines():
            event = json.loads(line)
            if event["event_type"] in ("stream_verified", "status_verified"):
                observations.append({"event_type": event["event_type"], "details": event["details"]})
    stream = case.get("stream_probe")
    summary = {
        "case_id": case_name,
        "attempt_id": attempt,
        "completed_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "suite_outcome": "passed" if passed else "failed",
        "runner_exit": result.returncode,
        "terminal": outcome,
        "identities": identities | {"image": image, "role": manifest["artifact_role"],
                                    "version": manifest["artifact"]["version_output"],
                                    "source": manifest.get("source")},
        "case_sha256": digest(work / "input.json"),
        "template_sha256": digest(EXAMPLES / f"{case_name}.json"),
        "criteria": (verify.DEFAULTS | stream.get("criteria", {})) if stream else case.get("status_probe"),
        "observations": observations,
        "measured": measured,
        "verification_error": verification_error,
    }
    if passed:
        destination = root.path / "summaries" / case_name
        destination.mkdir(exist_ok=True)
        checked_directory(destination)
        sync_directory(destination.parent)
        write_json(destination / f"{attempt}.json", summary)
        shutil.rmtree(work)
    else:
        write_json(work / "suite-result.json", summary)
        if outcome["cleanup"]["status"] not in ("verified", "not_allocated"):
            raise ValueError(f"cleanup was not verified; preserved active run {work}")
        destination = root.path / "failures" / case_name
        destination.mkdir(exist_ok=True)
        checked_directory(destination)
        work.rename(destination / attempt)
        sync_directory(destination)
    print(f"{case_name} {attempt}: {'passed' if passed else 'failed'}", flush=True)
    return passed, outcome["cleanup"]["status"] in ("verified", "not_allocated")


def run(args):
    runner, manifest_path, artifact_path = (pathlib.Path(p).resolve(strict=True) for p in (args.runner, args.manifest, args.artifact))
    manifest = json.loads(manifest_path.read_text())
    if not DIGEST.fullmatch(args.image) or args.repetitions < 1:
        raise ValueError("image must be a lowercase SHA-256 and repetitions must be positive")
    if manifest["artifact"]["path"] != artifact_path.name:
        raise ValueError("artifact filename does not match manifest")
    identities = {"runner": digest(runner), "manifest": digest(manifest_path), "artifact": digest(artifact_path)}
    if identities["artifact"] != manifest["artifact"]["sha256"]:
        raise ValueError("artifact digest does not match manifest")
    pinned = json.loads((pathlib.Path(__file__).parent / "reference.json").read_text())
    validate_pins(pinned, manifest, identities, args.image, args.case or CASES)
    root = SuiteRoot(args.root, create=True)
    failed = False
    try:
        ensure_no_active(root)
        for repetition in range(args.repetitions):
            print(f"repetition {repetition + 1}/{args.repetitions}", flush=True)
            for name in args.case or CASES:
                passed, clean = run_case(root, name, runner, manifest_path, artifact_path, manifest, args.image, identities)
                failed |= not passed
                if not clean:
                    raise ValueError("cleanup was not verified; inspect recovery state before another run")
    finally:
        root.close()
    return int(failed)


def prune(args):
    if args.keep < 0:
        raise ValueError("keep must be nonnegative")
    root = SuiteRoot(args.root, create=False)
    try:
        for case in sorted((root.path / "failures").iterdir()):
            checked_directory(case)
            if not ID.fullmatch(case.name):
                raise ValueError(f"invalid case directory: {case}")
            completed = []
            for attempt in case.iterdir():
                checked_directory(attempt)
                if not ATTEMPT.fullmatch(attempt.name):
                    raise ValueError(f"invalid attempt directory: {attempt}")
                record = json.loads((attempt / "suite-result.json").read_text())
                if record["suite_outcome"] != "failed" or record["case_id"] != case.name or record["attempt_id"] != attempt.name:
                    raise ValueError(f"invalid completed failure record: {attempt}")
                completed.append((datetime.datetime.fromisoformat(record["completed_utc"]), attempt.name, attempt))
            completed.sort(reverse=True)
            for _, _, path in completed[args.keep:]:
                print(f"pruning {path}", flush=True)
                shutil.rmtree(path)
    finally:
        root.close()
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    execute = commands.add_parser("run")
    for name in ("root", "runner", "manifest", "artifact", "image"):
        execute.add_argument(f"--{name}", required=True)
    execute.add_argument("--case", choices=CASES, action="append")
    execute.add_argument("--repetitions", type=int, default=3)
    execute.set_defaults(func=run)
    cleanup = commands.add_parser("prune")
    cleanup.add_argument("--root", required=True)
    cleanup.add_argument("--keep", type=int, default=3)
    cleanup.set_defaults(func=prune)
    args = parser.parse_args()
    try:
        return args.func(args)
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"suite error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
