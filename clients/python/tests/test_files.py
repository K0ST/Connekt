"""File transfer contract and cross-language checks with the actual Web Client."""

from concurrent.futures import ThreadPoolExecutor
import errno
import hashlib
import inspect
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import Mock, patch

from connekt_hub import ClientChannel, ConnektChannel, ConnektError, ConnektHub, FileProgress, FileSegment, PathTransferStats, Payload, Target
from connekt_hub._control import ControlConnection, InboundStream, PeerInfo
from connekt_hub._files import _Inbox, _valid_name, FileCoordinator
from connekt_hub._process import spawn_daemon
from _mock_ws_server import MockControlWsServer, MockWsConnection


class FilesTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.coordinator = FileCoordinator()
        self.inbox = _Inbox(self.coordinator, lambda file: file.save_to(self.folder, max_bytes=3))
        self.addCleanup(self.inbox.stop)

    def offer(self, attempt="1", name="data.txt", size=3, file_id="doc"):
        msg = {"id": file_id, "attempt": attempt, "op": "offer", "name": name, "size": size}
        return self.inbox.respond("a", msg)["status"]

    def receive(self, body=b"abc", attempt="1", src="a", file_id="doc"):
        stream = InboundStream(Mock(), 2, src, "files", {"file": "1", "id": file_id, "attempt": attempt})
        if body:
            stream._push_chunk(body)
        stream._push_close(True, None, None)
        self.inbox.receive(stream)

    def commit(self, attempt="1", body=b"abc", src="a", file_id="doc"):
        msg = {"op": "commit", "id": file_id, "attempt": attempt,
               "size": len(body), "sha256": hashlib.sha256(body).hexdigest()}
        return self.inbox.respond(src, msg)

    def test_names_and_ids_use_utf8_byte_limits_in_both_directions(self):
        channel = ControlConnection().channel("docs")
        for invalid in ("", "  ", "\u3000", "\x85", "a" * 257, "\u6587" * 85 + "ab",
                        "\U0001f4be" * 64 + "a", "\ud800"):
            with self.subTest(file_id=invalid):
                self.assertEqual(self.offer(file_id=invalid), "failed")
                self.assertEqual(self.offer(attempt=invalid), "failed")
                with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    channel.send_file_to("a", "unused", id=invalid)
        for invalid in ("", "\u3000", "trailing.", "trailing ", "prN.pdf", "NUL", "cOn.txt", "AUX",
                        "com1", "Lpt9.tar.gz", "a\x7fb", "a\x85b", "a\x9fb", "\u6587" * 85 + "a", "\ud800"):
            with self.subTest(name=invalid):
                self.assertEqual(self.offer(name=invalid), "rejected")
                with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    channel.send_file_to("a", "unused", name=invalid)
        for name in ("\u6587" * 85, "CONsole.txt", "COM0", "LPT10.dat"):
            with self.subTest(name=name):
                seen = Mock(side_effect=lambda f: f.reject("seen"))
                inbox = _Inbox(self.coordinator, seen)
                reply = inbox.respond("a", {"op": "offer", "name": name, "id": "\u6587" * 85 + "a",
                                            "attempt": "\U0001f4be" * 64})
                self.assertEqual(reply["reason"], "seen")
                seen.assert_called_once()

        self.assertEqual(self.offer(file_id="\x1c"), "accepted")

    def test_meta_requires_a_flat_map_within_compact_utf8_limit(self):
        seen = []
        def handler(file):
            seen.append(file.meta)
            file.reject("seen")
        inbox = _Inbox(self.coordinator, handler)
        self.addCleanup(inbox.stop)
        msg = {"op": "offer", "id": "doc", "attempt": "1", "name": "doc.txt"}
        maximum = {"a": "\U0001f4be" * 2045 + "////"}
        invalid = [[], "string", {"x": 1}, {"x": False}, {"x": None}, {"x": {}},
                   {1: "a"}, {"a": maximum["a"] + "x"}, {"a": "\ud800"}]
        channel = ControlConnection().channel("docs")
        for meta in [None, *invalid]:
            with self.subTest(meta=repr(meta)[:40]):
                self.assertEqual(inbox.respond("a", {**msg, "meta": meta})["reason"], "Invalid file offer")
                if meta is not None:
                    with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                        channel.send_file_to(["a", "b"], "unused", meta=meta)
                    with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                        channel.broadcast_file("unused", meta=meta)
        self.assertEqual(seen, [])
        self.assertEqual(inbox.respond("a", msg)["reason"], "seen")
        self.assertEqual(inbox.respond("a", {**msg, "attempt": "2", "meta": maximum})["reason"], "seen")
        self.assertEqual(seen, [{}, maximum])

    def test_full_offer_size_is_checked_before_sending(self):
        src = self.folder / "source"
        src.write_bytes(b"public")
        control = ControlConnection()
        control._request = Mock()
        for mime in ("\u00e9" * 8192, "\ud800"):
            with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                control.channel("files").send_file_to("a", src, mime=mime)
        control._request.assert_not_called()

    def test_source_replacement_while_waiting_for_acceptance_never_sends_bytes(self):
        src = self.folder / "source"
        src.write_bytes(b"public")
        control = ControlConnection()
        control._open_stream = Mock()
        actions = []

        def request(dst, channel, raw, timeout_ms):
            actions.append(json.loads(raw)["op"])
            if actions[-1] == "offer":
                src.rename(self.folder / "old")
                src.write_bytes(b"secret")
                return Payload.of('{"status":"accepted","window":262144}')
            return Payload.of('{"status":"cancelled"}')

        control._request = request
        with self.assertRaisesRegex(ConnektError, "File changed"):
            control.channel("files").send_file_to("a", src)
        control._open_stream.assert_not_called()
        self.assertEqual(actions, ["offer", "cancel"])

    def test_storage_failure_codes_hide_paths_and_reach_the_sender(self):
        control = ControlConnection()
        source = self.folder / "source"
        source.write_bytes(b"abc")
        for number, code in ((errno.EACCES, "PERMISSION_DENIED"), (errno.ENOSPC, "INSUFFICIENT_STORAGE"),
                             (errno.ENOENT, "DESTINATION_UNAVAILABLE"), (errno.ENOSYS, "STORAGE_UNSUPPORTED")):
            with self.subTest(code=code):
                attempt = str(number)
                message = {"op": "offer", "id": "doc", "attempt": attempt, "name": "data"}
                with patch("connekt_hub._files._Destination", side_effect=OSError(number, "error", "/secret/path")):
                    result = self.inbox.respond("a", message)
                self.assertEqual(result, {"status": "failed", "reason": code})
                control._request = Mock(return_value=Payload.of(json.dumps(result)))
                item = control.channel("docs").send_file_to(["a"], source)[0]
                self.assertEqual(item.status, "failed")
                self.assertEqual((item.error.code, item.error.message), (code, code))
        self.assertEqual(list(self.folder.iterdir()), [source])

    def test_storage_failure_during_write_and_commit_cleans_up(self):
        self.assertEqual(self.offer(), "accepted")
        with patch.object(self.coordinator.receiving["a"]._sink.handle, "write",
                          side_effect=OSError(errno.ENOSPC, "no space", "/secret/path")):
            self.receive()
        self.assertEqual(self.commit(), {"status": "failed", "reason": "INSUFFICIENT_STORAGE"})
        self.assertEqual(self.offer("2"), "accepted")
        self.receive(attempt="2")
        with patch("connekt_hub._files.os.fsync", side_effect=PermissionError("secret")):
            self.assertEqual(self.commit("2"), {"status": "failed", "reason": "PERMISSION_DENIED"})
        self.assertEqual(list(self.folder.iterdir()), [])

    def test_receiver_refuses_data_beyond_unacknowledged_window(self):
        inbox = _Inbox(self.coordinator, lambda file: file.save_to(self.folder))
        self.addCleanup(inbox.stop)
        offer = {"op": "offer", "id": "doc", "attempt": "1", "name": "data"}
        accepted = inbox.respond("a", offer)
        stream = InboundStream(Mock(), 2, "a", "files", {"file": "1", "id": "doc", "attempt": "1"})
        for _ in range(accepted["window"] // 65536):
            stream._push_chunk(bytes(65536))
        stream._push_chunk(b"x")
        stream._push_close(True)
        inbox.receive(stream)
        result = inbox.respond("a", {**offer, "op": "progress"})
        self.assertEqual(result["status"], "failed")
        self.assertEqual(list(self.folder.iterdir()), [])

    def test_sender_recovers_storage_failure_from_cancelled_stream(self):
        control = ControlConnection()
        source = self.folder / "source"
        source.write_bytes(b"abc")
        control._open_stream = Mock()
        control._open_stream.return_value.write.side_effect = ConnektError("STREAM_CANCELLED", "closed")
        def request(dst, channel, raw, timeout_ms):
            message = json.loads(raw)
            if message["op"] == "offer":
                return Payload.of('{"status":"accepted","window":262144}')
            return Payload.of('{"status":"failed","reason":"INSUFFICIENT_STORAGE"}')
        control._request = request
        with self.assertRaisesRegex(ConnektError, "INSUFFICIENT_STORAGE"):
            control.channel("docs").send_file_to("a", source)

    def test_verified_save_tracks_actual_source_attempt_and_repeated_commit(self):
        self.assertEqual(self.offer(), "accepted")
        self.receive(src="wrong")
        self.assertEqual(self.commit()["status"], "receiving")
        self.assertEqual(self.commit(src="wrong")["status"], "unknown")
        self.receive()
        saved = self.commit()
        self.assertEqual(saved["status"], "saved")
        self.assertEqual(saved, self.commit())
        self.assertEqual(self.commit(body=b"xyz")["status"], "failed")
        conflicting_size = {"op": "commit", "id": "doc", "attempt": "1", "size": 4, "sha256": saved["sha256"]}
        self.assertEqual(self.inbox.respond("a", conflicting_size)["status"], "failed")
        self.assertEqual(self.offer("2", size=0), "rejected")
        self.assertEqual(self.commit(), saved)
        self.assertEqual(list(self.folder.iterdir()), [self.folder / "data.txt"])
        self.assertEqual(self.offer("2", size=0, file_id="other"), "accepted")
        self.receive(b"", "2", file_id="other")
        self.assertEqual(self.commit("2", b"", file_id="other")["name"], "data (1).txt")
        self.assertEqual((self.folder / "data.txt").read_bytes(), b"abc")
        self.assertEqual((self.folder / "data (1).txt").read_bytes(), b"")

    def test_saved_id_is_scoped_to_source_channel_and_cache_lifetime(self):
        self.assertEqual(self.offer(), "accepted")
        self.receive()
        self.assertEqual(self.commit()["status"], "saved")
        retry = {"op": "offer", "id": "doc", "attempt": "retry", "name": "other.txt", "size": 0}
        self.assertEqual(self.inbox.respond("a", retry)["status"], "rejected")
        other = _Inbox(self.coordinator, lambda f: f.reject("seen"))
        self.assertEqual(other.respond("a", retry)["reason"], "seen")
        self.assertEqual(self.inbox.respond("b", retry)["status"], "accepted")
        self.inbox.respond("b", {**retry, "op": "cancel"})
        key = ("a", "doc", "1")
        saved_at, reply = self.inbox.recent[key]
        self.inbox.recent[key] = saved_at - 121, reply
        self.assertEqual(self.commit()["status"], "unknown")
        self.assertEqual(self.inbox.respond("a", retry)["status"], "accepted")
        self.inbox.respond("a", {**retry, "op": "cancel"})

    def test_missing_bytes_hash_mismatch_traversal_quota_and_cancel(self):
        for name in ("../target", "path/file", "..\\escape", "a\0b", "C:escape", "CON"):
            self.assertEqual(self.offer(name=name), "rejected")
        self.assertEqual(self.offer("big", size=4), "rejected")
        self.assertEqual(self.offer("1"), "accepted")
        self.receive(b"xyz")
        self.assertEqual(self.commit()["status"], "failed")
        self.assertEqual(self.offer("2", size=None), "accepted")
        self.receive(b"four", "2")
        self.assertEqual(self.commit("2")["status"], "failed")
        self.assertEqual(self.offer("3"), "accepted")
        self.receive(b"ab", "3")
        self.assertEqual(self.commit("3")["status"], "failed")
        self.assertEqual(self.offer("4"), "accepted")
        self.assertEqual(self.offer("5"), "queued")
        self.inbox.stop()
        self.assertEqual(list(self.folder.iterdir()), [])

    def test_duplicate_and_reserved_receivers_cannot_replace_an_existing_handler(self):
        control = ControlConnection()
        inbox = control.channel("docs").on_file(lambda file: file.reject())
        with self.assertRaisesRegex(ConnektError, "already registered"):
            control.channel("docs").on_file(lambda file: None)
        with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
            control.channel("__connekt.file.v1/docs").on_file(lambda file: None)
        reserved = control.channel("__connekt.file.v1/docs")
        for register in (reserved.on_request, reserved.on_stream):
            with self.assertRaisesRegex(ConnektError, "already registered"):
                register(lambda item: None)
        inbox.cancel()
        control.channel("docs").on_file(lambda file: None).cancel()

    def test_failed_receiver_registration_leaves_no_stale_handlers(self):
        for failures in ([OSError("stream")], [None, OSError("request"), None]):
            control = ControlConnection()
            control._ws = Mock()
            control._ws.send_text.side_effect = failures
            with self.assertRaises(OSError):
                control.channel("docs").on_file(lambda file: None)
            self.assertFalse(control._stream_handlers)
            self.assertFalse(control._req_handlers)
            self.assertFalse(control._files.inboxes)
            control._ws = None
            control.channel("docs").on_file(lambda file: None).cancel()

    def test_file_stream_buffer_is_limited_to_one_window(self):
        stream = InboundStream(Mock(), 2, "a", "__connekt.file.v1/docs", {})
        for _ in range(4):
            self.assertTrue(stream._try_push_chunk(bytes(65_536)))
        self.assertFalse(stream._try_push_chunk(b"x"))

    def test_bad_targets_and_unconfirmed_group_result(self):
        control = ControlConnection()
        ch = control.channel("docs")
        for target in ([], Target.ALL, ["a", Target.ALL], [""]):
            with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                ch.send_file_to(target, "x")
        self.assertEqual(ch.broadcast_file("x"), [])
        src = self.folder / "a"
        src.write_bytes(b"ok")
        control._open_stream = Mock()
        def request(dst, channel, raw, timeout_ms):
            op = json.loads(raw)["op"]
            if dst == "b":
                reply = {"status": "rejected"}
            elif op == "offer":
                reply = {"status": "accepted", "window": 262144}
            else:
                reply = {"status": "unknown"}
            return Payload.of(json.dumps(reply))
        control._request = request
        results = ch.send_file_to(["a", "b", "a"], src)
        self.assertEqual([r.status for r in results], ["unconfirmed", "rejected"])
        self.assertEqual(results[0].error.code, "CONFIRMATION_UNKNOWN")
        self.assertEqual(src.read_bytes(), b"ok")

    def test_progress_cancel_is_scoped_to_one_recipient_of_one_call(self):
        control = ControlConnection()
        src = self.folder / "source"
        src.write_bytes(bytes(128 * 1024))
        control._open_stream = Mock()
        calls = []
        def request(dst, channel, raw, timeout_ms):
            msg = json.loads(raw)
            calls.append((dst, msg["op"]))
            if msg["op"] == "offer":
                return Payload.of('{"status":"accepted","window":262144}')
            if msg["op"] == "cancel":
                return Payload.of('{"status":"cancelled"}')
            return Payload.of(json.dumps({**msg, "status": "saved", "name": "output"}))
        control._request = request
        group_cancel = threading.Event()
        old_events = []
        for stage in ("queued", "sending"):
            calls.clear()
            def on_progress(event):
                if event.peer_id == "first" and event.stage == stage and (stage == "queued" or event.bytes):
                    old_events.append(event)
                    event.cancel()
                    event.cancel()
            results = control.channel("group").send_file_to(
                ["first", "second"], src, on_progress=on_progress, cancel_event=group_cancel)
            self.assertEqual([result.status for result in results], ["cancelled", "saved"])
            self.assertFalse(group_cancel.is_set())
            self.assertNotIn(("first", "commit"), calls)
            self.assertIn(("second", "commit"), calls)
            if stage == "queued":
                self.assertNotIn(("first", "offer"), calls)
            else:
                self.assertIn(("first", "cancel"), calls)
        receipt = control.channel("group").send_file_to(
            "first", src, on_progress=lambda progress: old_events[0].cancel())
        self.assertEqual(receipt.size, src.stat().st_size)

    def test_active_cancellation_aborts_stream_and_never_commits(self):
        control = ControlConnection()
        src = self.folder / "sample"
        src.write_bytes(bytes(512 * 1024))
        cancel = threading.Event()
        calls = []
        def request(dst, channel, raw, timeout_ms):
            op = json.loads(raw)["op"]
            calls.append(op)
            if op == "offer":
                return Payload.of('{"status":"accepted","window":262144}')
            return Payload.of('{"status":"cancelled"}')
        control._request = request
        control._open_stream = Mock()
        with self.assertRaisesRegex(ConnektError, "STREAM_CANCELLED"):
            control.channel("docs").send_file_to(
                "peer", src, cancel_event=cancel,
                on_progress=lambda event: cancel.set() if event.bytes else None,
            )
        self.assertEqual(calls, ["offer", "cancel"])
        control._open_stream.return_value.abort.assert_called_once()
        self.assertTrue(src.exists())

    def test_pending_cancellation_across_channels(self):
        control = ControlConnection()
        started, release, cancel = threading.Event(), threading.Event(), threading.Event()
        def request(dst, channel, raw, timeout_ms):
            if json.loads(raw)["op"] == "offer":
                started.set()
                release.wait(3)
            return Payload.of('{"status":"rejected"}')
        control._request = request
        src = self.folder / "src"
        src.write_bytes(b"hello")
        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(control.channel("a").send_file_to, "p", src)
            self.assertTrue(started.wait(2))
            second = pool.submit(control.channel("b").send_file_to, "p", src, cancel_event=cancel)
            cancel.set()
            try:
                with self.assertRaisesRegex(ConnektError, "STREAM_CANCELLED"):
                    second.result(2)
                queued = []
                ready = threading.Event()
                def remember(progress):
                    if progress.stage == "queued":
                        queued.append(progress)
                        ready.set()
                pending = pool.submit(control.channel("b").send_file_to, ["p"], src, on_progress=remember)
                self.assertTrue(ready.wait(1))
                queued[0].cancel()
                self.assertEqual(pending.result(1)[0].status, "cancelled")
            finally:
                release.set()
            with self.assertRaisesRegex(ConnektError, "STREAM_REJECTED"):
                first.result(2)

    @unittest.skipUnless(shutil.which("node"), "Node needed for the real Web Client")
    def test_bidirectional_web_client_through_real_hub(self):
        root = Path(__file__).resolve().parents[3]
        binary = root / "server/target/debug/connekt-hub"
        with ConnektHub(spawn_daemon(str(binary), transports=["lan"],
                                     enable_udp_discovery=False, enable_bonjour=False)) as hub:
            received = threading.Event()
            hub.channel("received").on_request(lambda req: "ok" if received.wait(5) else "timeout")
            def receive(file):
                self.assertEqual(file.meta, {"source": "web"})
                file.save_to(self.folder)
            hub.channel("files").on_file(receive)
            resumed = []
            upload = hub.channel("resume-upload")
            upload.on_file(lambda file: file.save_to(self.folder, on_progress=resumed.append))
            upload.wait_for_registration("file")
            src = self.folder / "sample.bin"
            sample = bytes([37]) * (512 * 1024 + 9)
            src.write_bytes(sample)
            script = Path(__file__).with_name("file_peer.mjs")
            peer = subprocess.Popen(["node", "--experimental-strip-types", script, hub.url])
            try:
                client = hub.wait_for_client(timeout_ms=5000)
                channel = client.channel("files")
                self.assertEqual(channel.request("hello").text, "hello")
                events = []
                receipt = channel.send_file(src, id="python-to-web", meta={"source": "python"},
                                            on_progress=events.append, timeout_ms=5000)
                received.set()
                self.assertEqual(peer.wait(timeout=10), 0)
                self.assertEqual(receipt.sha256, hashlib.sha256(sample).hexdigest())
                self.assertEqual(receipt.name, "web.bin")
                self.assertEqual({p.stage for p in events}, {"queued", "sending", "confirming", "saved"})
                self.assertEqual((self.folder / "sample (1).bin").read_bytes(), sample)
                self.assertEqual(src.read_bytes(), sample)
                data = (self.folder / "resumed.bin").read_bytes()
                self.assertEqual(data, bytes((i + (i >> 16)) & 255 for i in range(8 * 65536)))
                self.assertEqual(resumed[-1].stage, "saved")
                self.assertEqual(resumed[-1].resumed_bytes, 65536)
                self.assertEqual(resumed[-1].by_path["lan"].bytes, len(data) - 65536)
                self.assertEqual(sum(segment.end - segment.start for segment in resumed[-1].segments), len(data))
            finally:
                received.set()
                if peer.poll() is None:
                    peer.terminate()
                    peer.wait(timeout=2)

    def test_receiver_progress_cancel_during_confirming_does_not_crash_or_abort(self):
        stages = []
        saved_sending = []

        def on_progress(event):
            stages.append(event.stage)
            if event.stage == "sending":
                saved_sending.append(event)
            if event.stage == "confirming":
                # Neither the confirming event nor a previously saved sending event
                # may abort the commit or clear self._sink before publish().
                event.cancel()
                for prev in saved_sending:
                    prev.cancel()

        receipt_holder = []
        done = threading.Event()

        def handler(file):
            try:
                receipt_holder.append(file.save_to(self.folder, on_progress=on_progress))
            finally:
                done.set()

        inbox = _Inbox(self.coordinator, handler)
        self.addCleanup(inbox.stop)
        offer = {"op": "offer", "id": "doc-confirm", "attempt": "1", "name": "ok.txt", "size": 3}
        self.assertEqual(inbox.respond("a", offer)["status"], "accepted")
        stream = InboundStream(Mock(), 2, "a", "files", {"file": "1", "id": "doc-confirm", "attempt": "1"})
        stream._push_chunk(b"abc")
        stream._push_close(True, None, None)
        inbox.receive(stream)

        reply = inbox.respond("a", {
            "op": "commit", "id": "doc-confirm", "attempt": "1",
            "size": 3, "sha256": hashlib.sha256(b"abc").hexdigest(),
        })
        self.assertEqual(reply["status"], "saved")
        self.assertEqual(reply["name"], "ok.txt")
        self.assertTrue(done.wait(2))
        self.assertEqual(len(receipt_holder), 1)
        self.assertEqual(receipt_holder[0].name, "ok.txt")
        self.assertEqual((self.folder / "ok.txt").read_bytes(), b"abc")
        self.assertEqual(stages, ["sending", "sending", "confirming", "saved"])

    def test_receiver_idle_timer_refreshes_on_save_to_and_progress_or_commit(self):
        accept_now = threading.Event()
        accepted_entry = []
        done = threading.Event()

        def handler(file):
            # Simulate delayed user acceptance; force _last into the past before save_to().
            file._last -= 25.0
            accepted_entry.append(file)
            accept_now.wait(2)
            file.save_to(self.folder)
            done.set()

        inbox = _Inbox(self.coordinator, handler)
        self.addCleanup(inbox.stop)
        accept_now.set()
        offer = {"op": "offer", "id": "doc-idle", "attempt": "1", "name": "idle.txt", "size": 3}
        self.assertEqual(inbox.respond("a", offer)["status"], "accepted")
        entry = accepted_entry[0]
        # After save_to() acceptance, _last must have been refreshed close to now.
        self.assertLess(time.monotonic() - entry._last, 2.0)

        # Simulate idle gap then progress and commit-before-eof refreshing _last.
        entry._last -= 20.0
        self.assertEqual(
            inbox.respond("a", {"op": "progress", "id": "doc-idle", "attempt": "1"})["status"],
            "receiving",
        )
        self.assertLess(time.monotonic() - entry._last, 2.0)

        entry._last -= 20.0
        self.assertEqual(
            inbox.respond("a", {
                "op": "commit", "id": "doc-idle", "attempt": "1",
                "size": 3, "sha256": hashlib.sha256(b"abc").hexdigest(),
            })["status"],
            "receiving",
        )
        self.assertLess(time.monotonic() - entry._last, 2.0)

        stream = InboundStream(Mock(), 2, "a", "files", {"file": "1", "id": "doc-idle", "attempt": "1"})
        stream._push_chunk(b"abc")
        stream._push_close(True, None, None)
        inbox.receive(stream)
        self.assertEqual(
            inbox.respond("a", {
                "op": "commit", "id": "doc-idle", "attempt": "1",
                "size": 3, "sha256": hashlib.sha256(b"abc").hexdigest(),
            })["status"],
            "saved",
        )
        self.assertTrue(done.wait(2))

    def test_duplicate_active_offer_rejects_conflicting_metadata(self):
        base = {
            "op": "offer", "id": "dup", "attempt": "1",
            "name": "data.txt", "size": 1, "mime": "text/plain", "meta": {"k": "v"},
        }
        self.assertEqual(self.inbox.respond("a", base)["status"], "accepted")
        # Identical duplicate offer replays acceptance.
        self.assertEqual(self.inbox.respond("a", dict(base))["status"], "accepted")
        # Mismatched name, size, bool size, mime, or meta must be rejected as conflicting.
        conflicts = [
            {**base, "name": "other.txt"},
            {**base, "size": 2},
            {**base, "size": None},
            {**base, "size": True},
            {**base, "mime": "application/octet-stream"},
            {**base, "mime": None},
            {**base, "meta": {"k": "different"}},
            {**base, "meta": {}},
        ]
        for bad in conflicts:
            with self.subTest(bad=bad):
                reply = self.inbox.respond("a", bad)
                self.assertEqual(reply, {"status": "failed", "reason": "Conflicting offer"})
        # Original transfer must remain intact and able to save.
        self.receive(b"x", attempt="1", file_id="dup")
        saved = self.commit(attempt="1", body=b"x", file_id="dup")
        self.assertEqual(saved["status"], "saved")

    def test_confirm_stops_immediately_on_non_timeout_errors(self):
        src = self.folder / "quick"
        src.write_bytes(b"ok")
        for code in ("PEER_OFFLINE", "NO_HANDLER", "INVALID_REQUEST", "STREAM_REJECTED", "STREAM_CANCELLED"):
            with self.subTest(code=code):
                control = ControlConnection()
                control._open_stream = Mock()
                commit_calls = []

                def request(dst, channel, raw, timeout_ms, err_code=code):
                    op = json.loads(raw)["op"]
                    if op == "offer":
                        return Payload.of('{"status":"accepted","window":262144}')
                    commit_calls.append(op)
                    raise ConnektError(err_code, "terminal error")

                control._request = request
                started = time.monotonic()
                with self.assertRaises(ConnektError) as ctx:
                    control.channel("docs").send_file_to("a", src, timeout_ms=30_000)
                elapsed = time.monotonic() - started
                self.assertEqual(ctx.exception.code, "CONFIRMATION_UNKNOWN")
                self.assertEqual(len(commit_calls), 1)
                self.assertLess(elapsed, 1.0)

    def test_remote_queue_has_an_absolute_deadline_and_releases_its_slot(self):
        source = self.folder / "queued.bin"
        source.write_bytes(b"abc")
        client = ControlConnection()
        client._can_use_native_file_send = lambda: False
        client._open_stream = Mock()
        waiting = True

        def respond(dst, ch, raw, timeout_ms=None):
            msg = json.loads(raw)
            if msg["op"] == "offer":
                return Payload.of('{"status":"queued"}' if waiting else '{"status":"accepted","window":1024}')
            return Payload.of(json.dumps({**msg, "status": "saved", "name": "queued.bin"}))

        client._request = respond
        channel = client.channel("queue")
        start = time.monotonic()
        with self.assertRaises(ConnektError) as caught:
            channel.send_file_to("peer", source, timeout_ms=20)
        self.assertEqual(caught.exception.code, "TIMEOUT")
        self.assertLess(time.monotonic() - start, 1)
        waiting = False
        self.assertEqual(channel.send_file_to("peer", source, timeout_ms=200).size, 3)

    def test_group_cancel_event_wakes_queued_offer_wait_promptly(self):
        src = self.folder / "wake"
        src.write_bytes(b"ok")
        control = ControlConnection()
        control._open_stream = Mock()
        first_queued = threading.Event()

        def request(dst, channel, raw, timeout_ms):
            op = json.loads(raw)["op"]
            if op == "offer":
                first_queued.set()
                return Payload.of('{"status":"queued"}')
            return Payload.of('{"status":"cancelled"}')

        control._request = request
        cancel = threading.Event()
        with ThreadPoolExecutor(max_workers=1) as pool:
            fut = pool.submit(control.channel("docs").send_file_to, "a", src, cancel_event=cancel)
            self.assertTrue(first_queued.wait(2))
            started = time.monotonic()
            cancel.set()
            with self.assertRaises(ConnektError) as ctx:
                fut.result(2)
            elapsed = time.monotonic() - started
        self.assertEqual(ctx.exception.code, "STREAM_CANCELLED")
        self.assertLess(elapsed, 0.08)

    def test_255_byte_collision_rename_produces_valid_utf8_filename(self):
        cases = [
            "a" * 251 + ".txt",
            "\u6587" * 83 + ".txt",
            "\u6587" * 85,
            "a." + "b" * 253,
        ]
        for idx, original_name in enumerate(cases):
            with self.subTest(case=idx):
                sub_dir = self.folder / f"case_{idx}"
                sub_dir.mkdir()
                (sub_dir / original_name).write_bytes(b"old")
                inbox = _Inbox(self.coordinator, lambda file, d=sub_dir: file.save_to(d, max_bytes=3))
                self.addCleanup(inbox.stop)
                offer = {"op": "offer", "id": f"long-{idx}", "attempt": "1", "name": original_name, "size": 3}
                self.assertEqual(inbox.respond("a", offer)["status"], "accepted")
                stream = InboundStream(Mock(), 2, "a", "files", {"file": "1", "id": f"long-{idx}", "attempt": "1"})
                stream._push_chunk(b"new")
                stream._push_close(True, None, None)
                inbox.receive(stream)
                saved = inbox.respond("a", {
                    "op": "commit", "id": f"long-{idx}", "attempt": "1",
                    "size": 3, "sha256": hashlib.sha256(b"new").hexdigest(),
                })
                self.assertEqual(saved["status"], "saved")
                renamed = saved["name"]
                self.assertNotEqual(renamed, original_name)
                self.assertTrue(_valid_name(renamed))
                self.assertLessEqual(len(renamed.encode("utf-8")), 255)
                self.assertEqual((sub_dir / original_name).read_bytes(), b"old")
                self.assertEqual((sub_dir / renamed).read_bytes(), b"new")

    def test_precheck_rejects_explicit_name_collision_before_transferring_bytes(self):
        existing = self.folder / "fixed.txt"
        existing.write_bytes(b"keep-me")
        errors = []
        done = threading.Event()

        def handler(file):
            try:
                file.save_to(self.folder, name="fixed.txt")
            except ConnektError as exc:
                errors.append(exc)
            finally:
                done.set()

        inbox = _Inbox(self.coordinator, handler)
        self.addCleanup(inbox.stop)
        reply = inbox.respond("a", {"op": "offer", "id": "collide", "attempt": "1", "name": "any.txt", "size": 100})
        self.assertEqual(reply, {"status": "failed", "reason": "DESTINATION_UNAVAILABLE"})
        self.assertTrue(done.wait(2))
        self.assertEqual(len(errors), 1)
        self.assertEqual(errors[0].code, "DESTINATION_UNAVAILABLE")
        self.assertEqual(existing.read_bytes(), b"keep-me")
        self.assertEqual(list(self.folder.iterdir()), [existing])

    @unittest.skipIf(os.name == "nt", "Unix hard-link fallback test")
    def test_os_link_eopnotsupp_fallback_succeeds_cleanly(self):
        with patch("connekt_hub._files.os.link", side_effect=OSError(errno.EOPNOTSUPP, "not supported")):
            self.assertEqual(self.offer("1", name="exfat.bin", size=3, file_id="fb1"), "accepted")
            self.receive(b"abc", attempt="1", file_id="fb1")
            saved = self.commit(attempt="1", body=b"abc", file_id="fb1")
            self.assertEqual(saved["status"], "saved")
            self.assertEqual(saved["name"], "exfat.bin")
            self.assertEqual((self.folder / "exfat.bin").read_bytes(), b"abc")

            # Collision rename must also succeed cleanly under the exclusive-rename fallback.
            self.assertEqual(self.offer("1", name="exfat.bin", size=3, file_id="fb2"), "accepted")
            self.receive(b"xyz", attempt="1", file_id="fb2")
            saved2 = self.commit(attempt="1", body=b"xyz", file_id="fb2")
            self.assertEqual(saved2["status"], "saved")
            self.assertEqual(saved2["name"], "exfat (1).bin")
            self.assertEqual((self.folder / "exfat (1).bin").read_bytes(), b"xyz")
        # No leftover .part files.
        self.assertEqual(sorted(p.name for p in self.folder.iterdir()), ["exfat (1).bin", "exfat.bin"])

    def test_commit_fsync_does_not_hold_incoming_lock(self):
        fsync_entered = threading.Event()
        fsync_release = threading.Event()
        real_fsync = os.fsync

        def slow_fsync(fd):
            fsync_entered.set()
            fsync_release.wait(3)
            return real_fsync(fd)

        self.assertEqual(self.offer(), "accepted")
        self.receive(b"abc")
        with patch("connekt_hub._files.os.fsync", side_effect=slow_fsync), \
                ThreadPoolExecutor(max_workers=2) as pool:
            commit_fut = pool.submit(self.commit)
            self.assertTrue(fsync_entered.wait(2))
            started = time.monotonic()
            progress_reply = self.inbox.respond("a", {"op": "progress", "id": "doc", "attempt": "1"})
            retry_reply = self.commit()
            elapsed = time.monotonic() - started
            self.assertLess(elapsed, 0.5)
            self.assertEqual(progress_reply, {"status": "receiving", "bytes": 3})
            self.assertEqual(retry_reply, {"status": "receiving", "bytes": 3})
            fsync_release.set()
            final = commit_fut.result(2)
        self.assertEqual(final["status"], "saved")
        self.assertEqual((self.folder / "data.txt").read_bytes(), b"abc")

    def test_progress_throttling_and_transport_group_resolution(self):
        src = self.folder / "big.bin"
        body = bytes([7]) * (512 * 1024)  # 8 chunks of 64 KiB
        src.write_bytes(body)
        control = ControlConnection()
        control._peers = [
            PeerInfo.from_dict({
                "peer_id": "p-usb",
                "transports": ["adb"],
                "active_transport": "adb",
            })
        ]
        control._open_stream = Mock()
        written_bytes = [0]

        def request(dst, channel, raw, timeout_ms):
            msg = json.loads(raw)
            if msg["op"] == "offer":
                return Payload.of('{"status":"accepted","window":262144}')
            if msg["op"] == "progress":
                written_bytes[0] = min(len(body), written_bytes[0] + 262144)
                return Payload.of(json.dumps({"status": "receiving", "bytes": written_bytes[0]}))
            return Payload.of(json.dumps({**msg, "status": "saved", "name": "big.bin"}))

        control._request = request
        events = []
        receipt = control.channel("docs").send_file_to("p-usb", src, on_progress=events.append)
        self.assertEqual(receipt.size, len(body))
        sending_events = [e for e in events if e.stage == "sending"]
        # 8 chunks sent instantaneously must be throttled below 9 sending emissions,
        # while still emitting initial 0-byte, first chunk, and final completion.
        self.assertLess(len(sending_events), 8)
        self.assertEqual(sending_events[0].bytes, 0)
        self.assertEqual(sending_events[1].bytes, 65536)
        self.assertEqual(sending_events[-1].bytes, len(body))
        self.assertIn("usb", sending_events[-1].by_path)
        self.assertEqual(sending_events[-1].segments[0].transport, "usb")

        with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
            control.channel("docs").send_file_to("p-usb", src, max_bytes_per_sec=-1)
        with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
            control.channel("docs").broadcast_file(src, max_bytes_per_sec=-1)

    def test_control_ws_rpc_multiplexing_without_http(self):
        http_called = []

        def _http_handler(method, req_path, headers, body):
            http_called.append((method, req_path))
            return (500, "text/plain", b"http must not be called")

        def _ws_handler(conn: MockWsConnection):
            conn.send_json({"event": "peer_list", "peers": []})
            seen = 0
            pending = []
            while not conn.closed_event.is_set():
                conn.received_event.wait(0.02)
                conn.received_event.clear()
                while seen < len(conn.received_json):
                    msg = conn.received_json[seen]
                    seen += 1
                    if msg.get("action") == "request":
                        pending.append(msg)
                        if len(pending) == 2:
                            # Reply out-of-order to verify call_id multiplexing.
                            for req in reversed(pending):
                                if req["payload"] == "fail":
                                    conn.send_json({
                                        "event": "request_result",
                                        "call_id": req["call_id"],
                                        "ok": False,
                                        "err_code": "NO_HANDLER",
                                        "err_msg": "none",
                                    })
                                else:
                                    conn.send_json({
                                        "event": "request_result",
                                        "call_id": req["call_id"],
                                        "ok": True,
                                        "payload_encoding": "utf8",
                                        "payload": "ws:" + req["payload"],
                                    })
                            pending.clear()

        def _serve(conn: MockWsConnection):
            reader = threading.Thread(target=conn.read_client_loop, daemon=True)
            reader.start()
            _ws_handler(conn)

        with MockControlWsServer(_serve, http_handler=_http_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                client.connect(timeout=2.0)
                with ThreadPoolExecutor(max_workers=2) as pool:
                    f1 = pool.submit(client.channel("rpc").request_to, "p1", "hello", 2000)
                    f2 = pool.submit(client.channel("rpc").request_to, "p1", "fail", 2000)
                    self.assertEqual(f1.result(2).text, "ws:hello")
                    with self.assertRaises(ConnektError) as ctx:
                        f2.result(2)
                    self.assertEqual(ctx.exception.code, "NO_HANDLER")
                self.assertEqual(http_called, [])
            finally:
                client.close()

    def test_native_receiver_decision_receipt_progress_and_disconnect(self):
        actions = []
        decision = threading.Event()
        def send(raw):
            msg = json.loads(raw)
            actions.append(msg)
            if msg["action"] == "file_decide":
                decision.set()
        control = ControlConnection()
        control._ws = Mock()
        control._ws.send_text.side_effect = send
        control._native_file_receive_supported = True
        receipts, failures, progress = [], [], []
        done = threading.Event()
        def receive(file):
            try:
                receipts.append(file.save_to("relative-inbox", name="copy.bin", max_bytes=32,
                                             on_progress=None if file.id == "quiet" else progress.append))
            except ConnektError as err:
                failures.append(err.code)
            finally:
                done.set()
        control.channel("upload").on_file(receive)
        self.assertTrue(next(m for m in actions if m["action"] == "register_stream")["native_file_receive"])
        offer = {"event": "file_offer", "ch": "upload", "call_id": "a", "id": "id", "src": "phone",
                 "name": "sample.bin", "size": 10, "meta": {}, "mime": None}
        control._handle_event(offer)
        self.assertTrue(decision.wait(2))
        self.assertEqual(actions[-1], {"action": "file_decide", "call_id": "a", "directory": os.path.abspath("relative-inbox"),
                                       "name": "copy.bin", "max_bytes": 32, "progress": True})
        control._handle_event({"event": "file_receive_progress", "call_id": "a", "stage": "sending",
                               "bytes": 8, "total_bytes": 10, "resumed_bytes": 2,
                               "by_path": {"usb": {"bytes": 6, "bytes_per_sec": 20}}})
        self.assertEqual(progress[0].resumed_bytes, 2)
        self.assertEqual(progress[0].by_path["usb"].bytes_per_sec, 20)
        progress[0].cancel()
        self.assertEqual(actions[-1], {"action": "file_receive_cancel", "call_id": "a"})
        control._handle_event({"event": "file_receive_result", "call_id": "a", "ok": True,
                               "receipt": {"id": "id", "name": "copy.bin", "size": 10, "sha256": "0"*64}})
        self.assertTrue(done.wait(2))
        self.assertEqual(receipts[0].name, "copy.bin")
        decision.clear()
        done.clear()
        control._handle_event(dict(offer, call_id="b", id="quiet"))
        self.assertTrue(decision.wait(2))
        self.assertFalse(actions[-1]["progress"])
        control.close()
        self.assertTrue(done.wait(2))
        self.assertEqual(failures, ["PEER_OFFLINE"])

    def test_native_file_send_progress_cancel_and_fallback(self):
        src = self.folder / "native.bin"
        src.write_bytes(b"0123456789")
        expected_sha = hashlib.sha256(b"0123456789").hexdigest()
        received_actions = []

        def _serve_native(conn: MockWsConnection):
            reader = threading.Thread(target=conn.read_client_loop, daemon=True)
            reader.start()
            conn.send_json({"event": "peer_list", "peers": []})
            seen = 0
            while not conn.closed_event.is_set():
                conn.received_event.wait(0.02)
                conn.received_event.clear()
                while seen < len(conn.received_json):
                    msg = conn.received_json[seen]
                    seen += 1
                    received_actions.append(msg)
                    if msg.get("action") == "file_send":
                        call_id = msg["call_id"]
                        if msg.get("id") == "ok-id":
                            conn.send_json({
                                "event": "file_progress",
                                "call_id": call_id,
                                "peer_id": msg["dst"],
                                "stage": "sending",
                                "bytes": 10,
                                "total_bytes": 10,
                                "resumed_bytes": 4,
                                "by_path": {"usb": {"bytes": 6, "bytes_per_sec": 5000}},
                                "segments": [
                                    {"start": 0, "end": 4, "transport": "resumed", "state": "resumed"},
                                    {"start": 4, "end": 10, "transport": "usb", "state": "done"},
                                ],
                            })
                            conn.send_json({
                                "event": "file_send_result",
                                "call_id": call_id,
                                "ok": True,
                                "receipt": {
                                    "id": msg["id"],
                                    "name": msg["name"],
                                    "size": 10,
                                    "sha256": expected_sha,
                                },
                            })
                        elif msg.get("id") == "cancel-id":
                            conn.send_json({
                                "event": "file_progress",
                                "call_id": call_id,
                                "peer_id": msg["dst"],
                                "stage": "sending",
                                "bytes": 5,
                                "total_bytes": 10,
                            })
                    elif msg.get("action") == "file_cancel":
                        conn.send_json({
                            "event": "file_send_result",
                            "call_id": msg["call_id"],
                            "ok": False,
                            "err_code": "STREAM_CANCELLED",
                            "err_msg": "Cancelled by client",
                        })

        with MockControlWsServer(_serve_native) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                client.connect(timeout=2.0)
                events = []
                receipt = client.channel("files").send_file_to(
                    "peer-1", src, id="ok-id", max_bytes_per_sec=100_000, on_progress=events.append
                )
                self.assertEqual(receipt.id, "ok-id")
                self.assertEqual(receipt.sha256, expected_sha)
                native_ev = [e for e in events if e.stage == "sending"][0]
                self.assertEqual(native_ev.resumed_bytes, 4)
                self.assertEqual(native_ev.by_path, {"usb": PathTransferStats(6, 5000)})
                self.assertEqual(
                    native_ev.segments,
                    [
                        FileSegment(0, 4, "resumed", "resumed"),
                        FileSegment(4, 10, "usb", "done"),
                    ],
                )
                send_actions = [a for a in received_actions if a.get("action") == "file_send"]
                self.assertEqual(send_actions[0]["max_bytes_per_sec"], 100_000)

                # Progress cancel must send file_cancel over WS.
                with self.assertRaises(ConnektError) as ctx:
                    client.channel("files").send_file_to(
                        "peer-1",
                        src,
                        id="cancel-id",
                        on_progress=lambda p: p.cancel() if p.stage == "sending" else None,
                    )
                self.assertEqual(ctx.exception.code, "STREAM_CANCELLED")
                self.assertTrue(any(a.get("action") == "file_cancel" for a in received_actions))
            finally:
                client.close()

        # Forbidden native file_send must transparently fall back to Python v1 _Send.
        def _serve_forbidden(conn: MockWsConnection):
            reader = threading.Thread(target=conn.read_client_loop, daemon=True)
            reader.start()
            conn.send_json({"event": "peer_list", "peers": []})
            seen = 0
            while not conn.closed_event.is_set():
                conn.received_event.wait(0.02)
                conn.received_event.clear()
                while seen < len(conn.received_json):
                    msg = conn.received_json[seen]
                    seen += 1
                    if msg.get("action") == "file_send":
                        conn.send_json({
                            "event": "file_send_result",
                            "call_id": msg["call_id"],
                            "ok": False,
                            "err_code": "FORBIDDEN",
                            "err_msg": "Native file_send disabled",
                        })

        with MockControlWsServer(_serve_forbidden) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                client.connect(timeout=2.0)
                client._open_stream = Mock()

                def v1_request(dst, ch, raw, timeout_ms=None):
                    msg = json.loads(raw)
                    if msg["op"] == "offer":
                        return Payload.of('{"status":"accepted","window":262144}')
                    return Payload.of(json.dumps({**msg, "status": "saved", "name": "native.bin"}))

                client._request = v1_request
                receipt = client.channel("files").send_file_to("peer-1", src, id="fb-v1")
                self.assertEqual(receipt.id, "fb-v1")
                self.assertEqual(receipt.sha256, expected_sha)
                self.assertFalse(client._native_file_send_supported)
            finally:
                client.close()

    def test_native_file_receive_error_code_normalization(self):
        cases = [
            ("REJECTED", "STREAM_REJECTED"),
            ("STREAM_REJECTED", "STREAM_REJECTED"),
            ("CANCELLED", "STREAM_CANCELLED"),
            ("STREAM_CANCELLED", "STREAM_CANCELLED"),
            ("FILE_ERROR", "HANDLER_ERROR"),
            ("RECEIVE_ERROR", "HANDLER_ERROR"),
            ("PERMISSION_DENIED", "PERMISSION_DENIED"),
        ]
        for idx, (wire_code, expected_code) in enumerate(cases):
            with self.subTest(wire_code=wire_code):
                decided = threading.Event()
                done = threading.Event()
                caught = []

                def send(raw):
                    if json.loads(raw)["action"] == "file_decide":
                        decided.set()

                control = ControlConnection()
                control._ws = Mock()
                control._ws.send_text.side_effect = send
                control._native_file_receive_supported = True

                def receive(file):
                    try:
                        file.save_to(self.folder)
                    except ConnektError as err:
                        caught.append(err.code)
                    finally:
                        done.set()

                control.channel("upload").on_file(receive)
                call_id = f"norm-{idx}"
                control._handle_event({
                    "event": "file_offer", "ch": "upload", "call_id": call_id, "id": f"id-{idx}",
                    "src": "phone", "name": "a.bin", "size": 5, "meta": {}, "mime": None,
                })
                self.assertTrue(decided.wait(2))
                control._handle_event({
                    "event": "file_receive_result", "call_id": call_id, "ok": False,
                    "err_code": wire_code, "err_msg": "failed",
                })
                self.assertTrue(done.wait(2))
                self.assertEqual(caught, [expected_code])
                control.close()

    def test_native_file_receive_progress_cancel_safety_and_idempotency(self):
        actions = []
        decided = threading.Event()
        fail_send = [False]

        def send(raw):
            if fail_send[0]:
                raise OSError("broken pipe")
            msg = json.loads(raw)
            actions.append(msg)
            if msg["action"] == "file_decide":
                decided.set()

        control = ControlConnection()
        control._ws = Mock()
        control._ws.send_text.side_effect = send
        control._native_file_receive_supported = True

        progress_by_id = {}
        done_by_id = {}
        results_by_id = {}

        def receive(file):
            evs = []
            progress_by_id[file.id] = evs
            done = done_by_id[file.id]
            try:
                results_by_id[file.id] = file.save_to(self.folder, on_progress=evs.append)
            except ConnektError as err:
                results_by_id[file.id] = err
            finally:
                done.set()

        control.channel("upload").on_file(receive)
        base_offer = {
            "event": "file_offer", "ch": "upload", "src": "phone",
            "name": "sample.bin", "size": 10, "meta": {}, "mime": None,
        }

        def cancel_count(call_id):
            return sum(1 for m in actions if m.get("action") == "file_receive_cancel" and m.get("call_id") == call_id)

        # 1. Retained progress.cancel() is idempotent during sending and safe after completion.
        done_by_id["f1"] = threading.Event()
        decided.clear()
        control._handle_event({**base_offer, "call_id": "c1", "id": "f1"})
        self.assertTrue(decided.wait(2))
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c1", "stage": "sending",
            "bytes": 4, "total_bytes": 10,
        })
        p1 = progress_by_id["f1"][0]
        p1.cancel()
        p1.cancel()
        self.assertEqual(cancel_count("c1"), 1)
        control._handle_event({
            "event": "file_receive_result", "call_id": "c1", "ok": False,
            "err_code": "CANCELLED", "err_msg": "cancelled",
        })
        self.assertTrue(done_by_id["f1"].wait(2))
        self.assertIsInstance(results_by_id["f1"], ConnektError)
        self.assertEqual(results_by_id["f1"].code, "STREAM_CANCELLED")
        # Calling again after completion must be a silent no-op (never PEER_OFFLINE).
        p1.cancel()
        self.assertEqual(cancel_count("c1"), 1)

        # 2. Retained sending progress.cancel() is a no-op once confirming or saved.
        done_by_id["f2"] = threading.Event()
        decided.clear()
        control._handle_event({**base_offer, "call_id": "c2", "id": "f2"})
        self.assertTrue(decided.wait(2))
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c2", "stage": "sending",
            "bytes": 10, "total_bytes": None,
        })
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c2", "stage": "confirming",
            "bytes": 10,
        })
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c2", "stage": "saved",
            "bytes": 10, "total_bytes": 10,
        })
        evs2 = progress_by_id["f2"]
        self.assertIsNone(evs2[0].total_bytes)
        self.assertIsNone(evs2[1].total_bytes)
        self.assertEqual(evs2[2].total_bytes, 10)
        for ev in evs2:
            ev.cancel()
        self.assertEqual(cancel_count("c2"), 0)
        control._handle_event({
            "event": "file_receive_result", "call_id": "c2", "ok": True,
            "receipt": {"id": "f2", "name": "sample.bin", "size": 10, "sha256": "a" * 64},
        })
        self.assertTrue(done_by_id["f2"].wait(2))
        self.assertEqual(results_by_id["f2"].id, "f2")
        evs2[0].cancel()
        self.assertEqual(cancel_count("c2"), 0)

        # 3. Calling retained progress.cancel() on broken socket or after control.close() never raises.
        done_by_id["f3"] = threading.Event()
        decided.clear()
        control._handle_event({**base_offer, "call_id": "c3", "id": "f3"})
        self.assertTrue(decided.wait(2))
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c3", "stage": "sending",
            "bytes": 2, "total_bytes": 10,
        })
        p3 = progress_by_id["f3"][0]
        fail_send[0] = True
        p3.cancel()
        fail_send[0] = False

        done_by_id["f4"] = threading.Event()
        decided.clear()
        control._handle_event({**base_offer, "call_id": "c4", "id": "f4"})
        self.assertTrue(decided.wait(2))
        control._handle_event({
            "event": "file_receive_progress", "call_id": "c4", "stage": "sending",
            "bytes": 2, "total_bytes": 10,
        })
        p4 = progress_by_id["f4"][0]
        control.close()
        self.assertTrue(done_by_id["f3"].wait(2))
        self.assertTrue(done_by_id["f4"].wait(2))
        p4.cancel()

    def test_file_progress_total_bytes_none_and_omitted_on_send(self):
        src = self.folder / "streamed.bin"
        src.write_bytes(b"hello")

        def _serve(conn: MockWsConnection):
            reader = threading.Thread(target=conn.read_client_loop, daemon=True)
            reader.start()
            conn.send_json({"event": "peer_list", "peers": []})
            seen = 0
            while not conn.closed_event.is_set():
                conn.received_event.wait(0.02)
                conn.received_event.clear()
                while seen < len(conn.received_json):
                    msg = conn.received_json[seen]
                    seen += 1
                    if msg.get("action") == "file_send":
                        call_id = msg["call_id"]
                        conn.send_json({
                            "event": "file_progress", "call_id": call_id, "stage": "sending",
                            "bytes": 1, "total_bytes": None,
                        })
                        conn.send_json({
                            "event": "file_progress", "call_id": call_id, "stage": "sending",
                            "bytes": 2,
                        })
                        conn.send_json({
                            "event": "file_progress", "call_id": call_id, "stage": "sending",
                            "bytes": 0, "total_bytes": 0,
                        })
                        conn.send_json({
                            "event": "file_send_result", "call_id": call_id, "ok": False,
                            "err_code": "REJECTED", "err_msg": "nope",
                        })

        with MockControlWsServer(_serve) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                client.connect(timeout=2.0)
                events = []
                with self.assertRaises(ConnektError) as ctx:
                    client.channel("files").send_file_to("p1", src, on_progress=events.append)
                self.assertEqual(ctx.exception.code, "STREAM_REJECTED")
                sending_totals = [e.total_bytes for e in events if e.stage == "sending"]
                self.assertEqual(sending_totals, [None, None, 0])
            finally:
                client.close()

    def test_broadcast_file_validates_all_options_with_zero_peers_and_explicit_signatures(self):
        control = ControlConnection()
        ch = control.channel("docs")
        for kwargs in (
            {"id": "  "},
            {"name": "../escape"},
            {"name": "CON"},
            {"mime": 123},
            {"mime": "\ud800"},
            {"timeout_ms": 0},
            {"timeout_ms": -5},
            {"timeout_ms": True},
            {"max_bytes_per_sec": -1},
            {"max_bytes_per_sec": True},
            {"meta": {"k": 1}},
        ):
            with self.subTest(kwargs=kwargs), self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                ch.broadcast_file("valid.bin", **kwargs)
        for bad_channel in ("", "  ", "__connekt.file.v1/x"):
            with self.subTest(channel=bad_channel), self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                control.channel(bad_channel).broadcast_file("valid.bin")

        # Verify explicit typed keyword parameters (no untyped **kwargs) on both methods.
        expected_kw = {"id", "name", "mime", "meta", "timeout_ms", "on_progress", "cancel_event", "max_bytes_per_sec"}
        for fn in (ClientChannel.send_file, ConnektChannel.broadcast_file):
            sig = inspect.signature(fn)
            self.assertFalse(
                any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values()),
                f"{fn.__qualname__} must not use untyped **kwargs",
            )
            kw_only = {name for name, p in sig.parameters.items() if p.kind == inspect.Parameter.KEYWORD_ONLY}
            self.assertEqual(kw_only, expected_kw)

        # Verify FileProgress docstring notes that stage == "sending" applies to both send and receive.
        doc = (FileProgress.__doc__ or "").lower()
        self.assertIn("sending", doc)
        self.assertIn("receive", doc)
