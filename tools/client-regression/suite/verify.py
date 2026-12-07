import argparse
import hashlib
import json
import pathlib
import re
import struct

if not __debug__:
    raise RuntimeError("verification must not run with Python assertions disabled")
DEFAULTS = dict(min_packets_per_second=300, max_sequence_break_percent=5,
                min_active_percent=80, min_silent_percent=99, min_opposed_percent=80,
                min_positive_percent=55, min_rms=512, min_playback_match_percent=90,
                min_playback_polarity_percent=30, min_playback_transitions=20,
                playback_amplitude_min=8000, playback_amplitude_max=8400)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def events(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def evidence_file(root, name):
    if not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", name) or name in (".", ".."):
        raise ValueError("invalid evidence filename")
    path = root / name
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"invalid evidence file: {path}")
    return path


def frames(data):
    data = data[data.index(b"\r\n\r\n") + 4:]
    result = []
    pos = 0
    while pos < len(data):
        first, second = data[pos:pos + 2]
        pos += 2
        size = second & 127
        if size in (126, 127):
            width = 2 if size == 126 else 8
            size = int.from_bytes(data[pos:pos + width], "big")
            pos += width
        mask = data[pos:pos + 4] if second & 128 else None
        pos += 4 if mask else 0
        payload = data[pos:pos + size]
        assert len(payload) == size and first & 0x80
        pos += size
        if mask:
            payload = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
        if first & 15 == 1:
            result.append(json.loads(payload))
    return result


def verify(root, runner, artifact, manifest, image):
    root = pathlib.Path(root)
    worker = root / "worker"
    case = json.loads((root / "case.json").read_text())
    name = case["case_id"]
    result = json.loads((worker / "worker-result.json").read_text())
    ev = events(worker / "worker-events.jsonl")
    journal = events(root / "journal.jsonl")
    assert case["environment"]["image_sha256"] == image
    assert result["case_id"] == case["case_id"] and result["attempt_id"] == case["attempt_id"]
    assert result["case_sha256"] == digest(root / "case.json")
    assert result["transcript"]["sha256"] == digest(worker / "worker-events.jsonl")
    assert result["transcript"]["byte_count"] == (worker / "worker-events.jsonl").stat().st_size
    assert result["outcome"]["code"] == "passed" and result["cleanup"]["status"] == "verified"
    assert [e["event_seq"] for e in journal] == list(range(1, len(journal) + 1))
    assert journal[-1]["event_type"] == "terminal_result"
    assert journal[-1]["details"]["outcome"]["code"] == "passed"
    assert journal[-1]["details"]["cleanup"]["status"] == "verified"
    assert any(e["event_type"] == "container_removed" for e in journal)
    assert any(e["event_type"] == "host_audio_restored" and e["details"]["timer_source"] == "" for e in journal)
    staged = next(e["details"] for e in journal if e["event_type"] == "staged_identity")
    for key, value in (("runner", runner), ("artifact", artifact), ("manifest", manifest)):
        assert staged[key]["sha256"] == value
        assert digest(evidence_file(root, staged[key]["id"])) == value
    assert staged["case"]["sha256"] == digest(root / "case.json")
    blobs = 0
    for entry in ev:
        blob = entry["details"].get("raw")
        if blob:
            path = evidence_file(worker, blob["id"])
            assert path.stat().st_size == blob["byte_count"] and digest(path) == blob["sha256"]
            blobs += 1
        if entry["event_type"] == "process_log":
            assert entry["details"]["dropped_bytes"] == 0
        if entry["event_type"] in ("fixture_event", "websocket_wire", "telemetry"):
            details = entry["details"]
            if "source_monotonic_ns" in details:
                assert details["source_monotonic_ns"] <= details["received_monotonic_ns"] <= entry["worker_monotonic_ns"]
    enabled = case.get("instrumentation", {}).get("audio_trace", True)
    modes = [e for e in ev if e["event_type"] == "audio_trace_mode"]
    assert len(modes) == 1 and modes[0]["details"]["enabled"] == enabled
    traces = [e["details"] for e in ev if e["event_type"] == "audio_trace"]
    if enabled:
        assert len(traces) == 1 and traces[0]["overwritten"] == 0
        trace = json.loads(evidence_file(worker, traces[0]["raw"]["id"]).read_text())
        assert trace["overwritten"] == 0 and len(trace["events"]) <= 16384
        times = [entry["elapsed_ns"] for entry in trace["events"]]
        assert times == sorted(times)
        assert all(entry["call_started_ns"] is None or entry["call_started_ns"] <= entry["elapsed_ns"] for entry in trace["events"])
    else:
        assert not traces and not (worker / "audio-timing.json").exists()
    wires = {}
    for incoming in (True, False):
        wire = b"".join(evidence_file(worker, e["details"]["raw"]["id"]).read_bytes() for e in ev
                        if e["event_type"] == "websocket_wire" and e["details"]["incoming"] == incoming)
        wires[incoming] = frames(wire)
    commands = [json.loads(m["message"]) for m in wires[False] if m.get("context") == "user"]
    wire_messages = [json.loads(m["message"]) for m in wires[True]
                     if m.get("event") == "say" and m.get("room") == "synthetic"]
    def relevant(message):
        level = message.get("levelEvent", {})
        return (message.get("speaker"), level.get("connected"), level.get("leftRoomMute"),
                level.get("rightRoomMute"), level.get("metronomeMute"),
                tuple(p["clientId"] for p in level.get("players", [])))
    for event in ev:
        if event["event_type"] == "telemetry":
            assert relevant(event["details"]["message"]) in [relevant(m) for m in wire_messages]
    levels = [(e["details"]["source_monotonic_ns"], e["details"]["message"].get("levelEvent", {}))
              for e in ev if e["event_type"] == "telemetry"]
    def sent(id):
        return next(e["details"]["source_monotonic_ns"] for e in ev
                    if e["event_type"] == "fixture_event"
                    and e["details"]["event"]["kind"] == "websocket_message_sent"
                    and e["details"]["event"]["correlation_id"] == id)
    if "status_probe" in case:
        cfg = case["status_probe"]
        at = sent(cfg["message"])
        assert any(t <= at and level.get("metronomeMute") == cfg["initial_mute"] for t, level in levels)
        assert any(t >= at and level.get("metronomeMute") == cfg["expected_mute"] for t, level in levels)
        assert commands == [{"param": 42, "iValue1": 0}]
        return dict(case=name, blobs=blobs, metronome_command_ns=at)

    cfg = case["stream_probe"]
    crit = DEFAULTS | cfg.get("criteria", {})
    channel = cfg.get("mute_channel", 0)
    assert commands[0]["param"] == 21 and commands[0]["iValue1"] == cfg["udp_port"]
    assert commands[0]["iValue2"] == cfg["client_id"]
    assert commands[1]["param"] == 36 and commands[1]["iValue1"] == channel and commands[1]["iValue2"] == 1
    if "recovery" in cfg:
        assert commands[2]["param"] == 36 and commands[2]["iValue1"] == channel and commands[2]["iValue2"] == 0
    received, sent_packets = [], []
    index = json.loads((worker / "udp-index.json").read_text())
    data = (worker / "udp-datagrams.bin").read_bytes()
    offset = 0
    for rec in index:
        assert rec["offset"] == offset and rec["length"] == 540 and rec["peer"] == "127.0.0.1:9991"
        packet = data[offset:offset + 540]
        offset += 540
        t = rec["source_monotonic_ns"]
        if rec["direction"] == "received":
            assert int.from_bytes(packet[20:24], "big") == cfg["client_id"]
            received.append((t, packet))
        else:
            assert rec["direction"] == "sent" and int.from_bytes(packet[20:24], "big") == cfg["remote_id"]
            seq = int.from_bytes(packet[24:28], "big")
            assert seq == len(sent_packets)
            assert packet[28:284] == (0xA000 if seq % 2 == 0 else 0x6000).to_bytes(2, "big") * 128
            assert packet[284:540] == b"\x80\x00" * 128
            sent_packets.append((t, packet))
    assert offset == len(data)
    first = next(e["details"]["worker_monotonic_ns"] for e in ev if e["event_type"] == "first_packet_observed")
    connect, mute = sent(cfg["connect_message"]), sent(cfg["mute_message"])
    capture = next(e["details"]["source_monotonic_ns"] for e in ev if e["event_type"] == "fixture_event"
                   and e["details"]["event"]["kind"] == "audio_capture_recorded")
    assert connect <= received[0][0] <= connect + cfg["connect_budget_ms"] * 1_000_000
    assert connect <= capture <= connect + cfg["connect_budget_ms"] * 1_000_000
    def check_window(start, end, kind):
        packets = [packet for t, packet in received if start <= t < end]
        required = ((end - start) // 1_000_000) * crit["min_packets_per_second"] // 1000
        assert len(packets) >= required and packets
        seq = [int.from_bytes(p[24:28], "big") for p in packets]
        gaps = sum((b - a) % (1 << 32) != 1 for a, b in zip(seq, seq[1:]))
        assert gaps * 100 <= len(packets) * crit["max_sequence_break_percent"]
        left, right = [], []
        for packet in packets:
            left.extend(v - 32766 for v in struct.unpack(">128H", packet[28:284]))
            right.extend(v - 32766 for v in struct.unpack(">128H", packet[284:540]))
        n = len(left)
        def active(values):
            assert sum(abs(v) > 32 for v in values) * 100 >= n * crit["min_active_percent"]
            assert sum(v * v for v in values) >= n * crit["min_rms"] ** 2
        if kind != "muted":
            active(left)
            active(right)
            assert sum(abs(a) > 32 and abs(b) > 32 and abs(a + b) <= 2
                       for a, b in zip(left, right)) * 100 >= n * crit["min_opposed_percent"]
            if kind == "baseline":
                assert sum(v > 32 for v in left) * 100 >= n * crit["min_positive_percent"]
        else:
            muted, other = (left, right) if channel == 0 else (right, left)
            active(other)
            assert sum(v == 0 for v in muted) * 100 >= n * crit["min_silent_percent"]
        return len(packets)
    ms = 1_000_000
    counts = [check_window(first + cfg["warmup_ms"] * ms, mute, "baseline"),
              check_window(mute + cfg["settle_ms"] * ms,
                           mute + (cfg["settle_ms"] + cfg["muted_ms"]) * ms, "muted")]
    mute_field = "leftRoomMute" if channel == 0 else "rightRoomMute"
    assert any(t >= mute and l.get("connected") is True and l.get(mute_field) is True
               and (channel == 0 or l.get("leftRoomMute") is False)
               and any(p["clientId"] == cfg["remote_id"] for p in l.get("players", [])) for t, l in levels)
    if "recovery" in cfg:
        r = cfg["recovery"]
        unmute = sent(r["message"])
        assert unmute >= mute + (cfg["settle_ms"] + cfg["muted_ms"]) * ms
        counts.append(check_window(unmute + r["settle_ms"] * ms,
                                   unmute + (r["settle_ms"] + r["active_ms"]) * ms, "recovery"))
        assert any(t >= unmute and l.get("connected") is True and l.get("leftRoomMute") is False
                   and l.get("rightRoomMute") is False
                   and any(p["clientId"] == cfg["remote_id"] for p in l.get("players", [])) for t, l in levels)
    if "interruption" in cfg:
        r = cfg["interruption"]
        pause = next(e["details"]["source_monotonic_ns"] for e in ev if e["event_type"] == "replies_paused")
        resume = next(e["details"]["source_monotonic_ns"] for e in ev if e["event_type"] == "replies_resumed")
        assert r["min_pause_ms"] * ms <= resume - pause <= r["max_pause_ms"] * ms
        pr = sum(pause <= t < resume for t, _ in received)
        ps = sum(pause <= t < resume for t, _ in sent_packets)
        rr = sum(resume <= t < resume + r["resumed_ms"] * ms for t, _ in received)
        rs = sum(resume <= t < resume + r["resumed_ms"] * ms for t, _ in sent_packets)
        assert ps == 0 and pr >= ((resume - pause) // ms) * crit["min_packets_per_second"] // 1000
        assert min(rr, rs) >= r["resumed_ms"] * crit["min_packets_per_second"] // 1000
        assert any(pause <= t < resume and l.get("connected") is True and l.get(mute_field) is True
                   and not any(p["clientId"] == cfg["remote_id"] for p in l.get("players", [])) for t, l in levels)
        assert any(t >= resume and l.get("connected") is True and l.get(mute_field) is True
                   and any(p["clientId"] == cfg["remote_id"] for p in l.get("players", [])) for t, l in levels)
    pcm = (worker / "audio-capture.pcm").read_bytes()
    assert len(pcm) == 48000 * 4
    lo, hi = crit["playback_amplitude_min"], crit["playback_amplitude_max"]
    polarity = [1 if lo <= l <= hi and lo <= r <= hi else -1 if -hi <= l <= -lo and -hi <= r <= -lo else 0
                for l, r in struct.iter_unpack("<hh", pcm)]
    pos, neg = polarity.count(1), polarity.count(-1)
    assert (pos + neg) * 100 >= 48000 * crit["min_playback_match_percent"]
    assert min(pos, neg) * 100 >= 48000 * crit["min_playback_polarity_percent"]
    nonzero = [v for v in polarity if v]
    assert sum(a != b for a, b in zip(nonzero, nonzero[1:])) >= crit["min_playback_transitions"]
    good = 0
    for start in range(0, len(polarity), 1024):
        part = polarity[start:start + 1024]
        best = max(sum(value == (1 if (i + phase) // 128 % 2 == 0 else -1)
                       for i, value in enumerate(part)) for phase in range(256))
        if best * 100 >= len(part) * crit["min_playback_match_percent"]:
            good += len(part)
    assert good * 100 >= 48000 * crit["min_playback_match_percent"]
    return dict(case=name, blobs=blobs, udp_received=len(received), udp_sent=len(sent_packets),
                window_packets=counts, pcm_positive=pos, pcm_negative=neg, pcm_phase_frames=good)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Independently verify one completed client case")
    parser.add_argument("output", type=pathlib.Path)
    parser.add_argument("--runner-sha256", required=True)
    parser.add_argument("--artifact-sha256", required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--image-sha256", required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.output, args.runner_sha256, args.artifact_sha256,
                            args.manifest_sha256, args.image_sha256), indent=2))
