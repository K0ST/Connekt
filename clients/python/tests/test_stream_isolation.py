"""Category: Stream concurrency, isolation & close wakeup tests (M4-Python)."""

from concurrent.futures import ThreadPoolExecutor
import json
import threading
import time
import unittest
from unittest import mock
from typing import List, Optional

from connekt_hub._control import ControlConnection
from connekt_hub import ConnektError, InboundStream, Payload

from _mock_ws_server import MockControlWsServer, MockWsConnection


class StreamIsolationAndWakeupTest(unittest.TestCase):
    def test_odd_writer_and_even_reader_close_independently(self) -> None:
        client = ControlConnection()
        self.addCleanup(client.close)
        client._ws = mock.Mock()
        files = client.channel("files")
        first = files.open_stream("phone")
        second = files.open_stream("phone")
        self.assertEqual([first.stream_id, second.stream_id], [1, 3])
        client._ws.send_text.reset_mock()
        for sid in (0, 1):
            client._handle_event({"event": "stream_open", "stream_id": sid, "ch": "files"})
        client._ws.send_text.assert_not_called()

        incoming = InboundStream(client, 2, "phone", "files", {})
        client._inbound_streams[2] = incoming
        client._handle_event({"event": "stream_close", "stream_id": 1, "ok": True})
        self.assertFalse(first.is_closed)
        client._handle_event({"event": "stream_close", "stream_id": 1, "ok": False})
        self.assertTrue(first.is_closed)
        self.assertFalse(incoming.is_finished)
        client._handle_event({"event": "stream_close", "stream_id": 2, "ok": False})
        self.assertTrue(incoming.is_finished)
        self.assertFalse(second.is_closed)

    def test_second_reader_cannot_take_chunks_or_cancel_first_reader(self) -> None:
        stream = InboundStream(ControlConnection(), 2, "phone", "files", {})
        for chunk in (b"one", b"two", b"three"):
            self.assertTrue(stream._try_push_chunk(chunk))
        stream._push_close(True)
        reader = iter(stream)
        self.assertEqual(next(reader).bytes, b"one")
        with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
            next(iter(stream))
        self.assertEqual([item.bytes for item in reader], [b"two", b"three"])
        self.assertEqual(list(stream), [])

    def test_whole_writes_and_close_do_not_interleave(self) -> None:
        for action in ("write", "close"):
            with self.subTest(action=action):
                client = ControlConnection()
                ws = mock.Mock()
                client._ws = ws
                self.addCleanup(client.close)
                stream = client.channel("files").open_stream("phone")
                started, resume = threading.Event(), threading.Event()
                frames = []

                def send(data: bytes) -> None:
                    frames.append(data[4:5])
                    if len(frames) == 1:
                        started.set()
                        self.assertTrue(resume.wait(2))

                ws.send_binary.side_effect = send
                ws.send_text.side_effect = lambda data: frames.append(json.loads(data)["action"])
                with ThreadPoolExecutor(max_workers=2) as pool:
                    first = pool.submit(stream.write, b"a" * 65537)
                    try:
                        self.assertTrue(started.wait(1))
                        self.assertFalse(stream.try_write(b"skip"))
                        second = pool.submit(stream.write, b"b") if action == "write" else pool.submit(stream.close)
                        self.assertFalse(second.done())
                    finally:
                        resume.set()
                    first.result(timeout=1)
                    second.result(timeout=1)
                self.assertEqual(frames, [b"a", b"a", b"b" if action == "write" else "stream_close"])

    def test_failed_open_and_invalid_targets_do_not_leave_streams(self) -> None:
        client = ControlConnection()
        self.addCleanup(client.close)
        ws = mock.Mock()
        client._ws = ws
        channel = client.channel("files")
        for dst in ("", [], ["phone", " "], None):
            with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                channel.open_stream(dst)
            with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                channel.send_to(dst, "data")
        ws.send_text.assert_not_called()
        ws.send_text.side_effect = OSError("offline")
        with self.assertRaisesRegex(ConnektError, "PEER_OFFLINE"):
            channel.open_stream("phone")
        self.assertEqual(client._outbound_streams, {})

    def test_old_stream_cancellation_cannot_close_reused_id(self) -> None:
        client = ControlConnection()
        self.addCleanup(client.close)
        client._ws = mock.Mock()
        old = InboundStream(client, 2, "phone", "files", {})
        current = InboundStream(client, 2, "phone", "files", {})
        client._inbound_streams[2] = current
        old.cancel()
        self.assertIs(client._inbound_streams[2], current)
        client._ws.send_text.assert_not_called()

    def test_try_write_aborts_on_partial_send_instead_of_returning_false(self) -> None:
        client = ControlConnection()
        ws = mock.Mock()
        ws.send_binary.side_effect = [None, OSError("second send failed")]
        client._ws = ws
        try:
            stream = client.channel("files").open_stream("phone")
            with self.assertRaisesRegex(ConnektError, "partial data") as ctx:
                stream.try_write(bytes(65_537))
            self.assertEqual(ctx.exception.code, "STREAM_CANCELLED")
            self.assertTrue(stream.is_closed)
            self.assertFalse(stream.try_write(b"retry"))
            self.assertEqual(ws.send_binary.call_count, 2)
            close = json.loads(ws.send_text.call_args.args[0])
            self.assertEqual(close["action"], "stream_close")
            self.assertFalse(close["ok"])
            self.assertNotIn(stream.stream_id, client._outbound_streams)
        finally:
            client.close()

    def test_stalled_stream_never_blocks_control_requests_events_or_sibling_streams(self) -> None:
        server_conn_holder: List[MockWsConnection] = []
        server_ready = threading.Event()

        def _handler(conn: MockWsConnection) -> None:
            server_conn_holder.append(conn)
            conn.send_json({"event": "peer_list", "peers": []})
            server_ready.set()
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)

            stalled_release = threading.Event()
            stalled_opened = threading.Event()
            stalled_errors: List[Exception] = []

            def _stalled_stream_handler(stream: InboundStream) -> None:
                stalled_opened.set()
                # Deliberately do NOT read until released
                stalled_release.wait(timeout=5.0)
                try:
                    for _chunk in stream:
                        pass
                except Exception as exc:
                    stalled_errors.append(exc)

            fast_chunks: List[bytes] = []
            fast_done = threading.Event()

            def _fast_stream_handler(stream: InboundStream) -> None:
                for chunk in stream:
                    fast_chunks.append(chunk.bytes)
                fast_done.set()

            got_msg = threading.Event()
            msgs: List[str] = []
            client.channel("stalled").on_stream(_stalled_stream_handler)
            client.channel("fast").on_stream(_fast_stream_handler)
            client.channel("rpc").on_request(lambda req: Payload.of(f"ok:{req.text}"))
            client.channel("notify").on_message(lambda m: (msgs.append(m.text), got_msg.set()))

            try:
                client.connect(timeout=2.0)
                self.assertTrue(server_ready.wait(timeout=1.0))
                conn = server_conn_holder[0]

                # 1. Open stalled stream #2 and push 300 chunks (> default 256-chunk cap)
                conn.send_json(
                    {"event": "stream_open", "stream_id": 2, "src": "dev/a", "ch": "stalled", "meta": {}}
                )
                self.assertTrue(stalled_opened.wait(timeout=1.0))
                for i in range(300):
                    conn.send_stream_chunk(2, f"stalled-{i:04d}".encode("ascii"))

                # 2. Immediately send RPC request, DATA message, and sibling stream #4 over the SAME WS!
                conn.send_json(
                    {
                        "event": "request",
                        "req_id": 77,
                        "src": "dev/a",
                        "ch": "rpc",
                        "payload_encoding": "utf8",
                        "payload": "ping-while-stalled",
                        "ts_ms": 1,
                    }
                )
                conn.send_json(
                    {
                        "event": "message",
                        "src": "dev/a",
                        "dst": "pc",
                        "ch": "notify",
                        "payload_encoding": "utf8",
                        "payload": "still-alive",
                        "ts_ms": 2,
                    }
                )
                conn.send_json(
                    {"event": "stream_open", "stream_id": 4, "src": "dev/b", "ch": "fast", "meta": {}}
                )
                conn.send_stream_chunk(4, b"hello-")
                conn.send_stream_chunk(4, b"fast")
                conn.send_json({"event": "stream_close", "stream_id": 4, "ok": True})

                # 3. Verify ALL other operations complete promptly without blocking!
                self.assertTrue(got_msg.wait(timeout=1.5), "message event must not be blocked by stalled stream")
                self.assertEqual(msgs, ["still-alive"])
                self.assertTrue(fast_done.wait(timeout=1.5), "sibling stream must not be blocked by stalled stream")
                self.assertEqual(b"".join(fast_chunks), b"hello-fast")

                # Wait for RPC response and upstream STREAM_CANCELLED for stalled stream #2
                deadline = time.monotonic() + 2.0
                rpc_resp = None
                cancel_msg = None
                while time.monotonic() < deadline and (rpc_resp is None or cancel_msg is None):
                    for item in list(conn.received_json):
                        if item.get("action") == "respond" and item.get("req_id") == 77:
                            rpc_resp = item
                        if item.get("action") == "stream_close" and item.get("stream_id") == 2:
                            cancel_msg = item
                    if rpc_resp is None or cancel_msg is None:
                        time.sleep(0.01)

                self.assertIsNotNone(rpc_resp, "RPC response must return while another stream is stalled")
                assert rpc_resp is not None
                self.assertTrue(rpc_resp.get("ok"))
                self.assertEqual(rpc_resp.get("payload"), "ok:ping-while-stalled")

                self.assertIsNotNone(cancel_msg, "overflowed stalled stream must send STREAM_CANCELLED upstream")
                assert cancel_msg is not None
                self.assertFalse(cancel_msg.get("ok"))
                self.assertEqual(cancel_msg.get("err_code"), "STREAM_CANCELLED")

                # 4. When stalled handler eventually tries to iterate, it receives STREAM_CANCELLED (never silent EOF)
                stalled_release.set()
                deadline2 = time.monotonic() + 1.5
                while time.monotonic() < deadline2 and not stalled_errors:
                    time.sleep(0.01)
                self.assertEqual(len(stalled_errors), 1)
                self.assertIsInstance(stalled_errors[0], ConnektError)
                self.assertEqual(stalled_errors[0].code, "STREAM_CANCELLED")  # type: ignore[attr-defined]
            finally:
                reader = client._reader_thread
                client.close()
                if reader is not None:
                    self.assertFalse(reader.is_alive(), "reader thread must exit cleanly after client.close()")

    def test_close_wakes_blocked_stream_readers_and_full_queue_pushers_and_exits_reader(self) -> None:
        server_conn_holder: List[MockWsConnection] = []
        server_ready = threading.Event()

        def _handler(conn: MockWsConnection) -> None:
            server_conn_holder.append(conn)
            conn.send_json({"event": "peer_list", "peers": []})
            server_ready.set()
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)

            reader_started = threading.Event()
            reader_done = threading.Event()
            reader_error: List[Optional[Exception]] = [None]

            def _waiting_stream_handler(stream: InboundStream) -> None:
                reader_started.set()
                try:
                    for _chunk in stream:
                        pass
                except Exception as exc:
                    reader_error[0] = exc
                finally:
                    reader_done.set()

            client.channel("wait_read").on_stream(_waiting_stream_handler)

            client.connect(timeout=2.0)
            self.assertTrue(server_ready.wait(timeout=1.0))
            conn = server_conn_holder[0]
            reader_thread = client._reader_thread
            self.assertIsNotNone(reader_thread)

            # 1. Start a stream consumer thread blocked waiting for the next chunk
            conn.send_json(
                {"event": "stream_open", "stream_id": 10, "src": "dev/a", "ch": "wait_read", "meta": {}}
            )
            self.assertTrue(reader_started.wait(timeout=1.0))
            time.sleep(0.03)
            self.assertFalse(reader_done.is_set())

            # 2. Also attach a full-queue stream with a thread blocked inside _push_chunk()
            full_stream = InboundStream(
                client,
                stream_id=12,
                src="dev/a",
                channel="wait_write",
                meta={},
                max_buffered_chunks=2,
            )
            full_stream._push_chunk(b"c0")
            full_stream._push_chunk(b"c1")
            with client._lock:
                client._inbound_streams[12] = full_stream

            pusher_done = threading.Event()

            def _blocked_pusher() -> None:
                full_stream._push_chunk(b"c2")
                pusher_done.set()

            pusher_thread = threading.Thread(target=_blocked_pusher, daemon=True)
            pusher_thread.start()
            time.sleep(0.03)
            self.assertFalse(pusher_done.is_set(), "pusher must be blocked on full queue before close()")

            # 3. client.close() MUST wake BOTH blocked threads AND terminate _reader_thread promptly!
            t0 = time.monotonic()
            client.close()
            elapsed = time.monotonic() - t0
            self.assertLess(elapsed, 1.0, f"client.close() took too long: {elapsed:.3f}s")
            self.assertTrue(reader_done.wait(timeout=1.0), "client.close() must wake blocked stream reader")
            self.assertIsInstance(reader_error[0], ConnektError)
            assert isinstance(reader_error[0], ConnektError)
            self.assertEqual(reader_error[0].code, "PEER_OFFLINE")
            self.assertTrue(pusher_done.wait(timeout=1.0), "client.close() must wake blocked full-queue pusher")
            assert reader_thread is not None
            self.assertFalse(reader_thread.is_alive(), "reader thread must exit cleanly after client.close()")

    def test_active_large_stream_exceeding_buffer_cap_preserves_exact_integrity(self) -> None:
        server_conn_holder: List[MockWsConnection] = []
        server_ready = threading.Event()

        def _handler(conn: MockWsConnection) -> None:
            server_conn_holder.append(conn)
            conn.send_json({"event": "peer_list", "peers": []})
            server_ready.set()
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            received_chunks = [0]
            received_bytes = [0]
            stream_done = threading.Event()

            def _active_handler(stream: InboundStream) -> None:
                for chunk in stream:
                    received_chunks[0] += 1
                    received_bytes[0] += len(chunk)
                stream_done.set()

            client.channel("bulk").on_stream(_active_handler)
            try:
                client.connect(timeout=2.0)
                self.assertTrue(server_ready.wait(timeout=1.0))
                conn = server_conn_holder[0]

                conn.send_json(
                    {"event": "stream_open", "stream_id": 20, "src": "dev/a", "ch": "bulk", "meta": {}}
                )
                # Send 320 chunks of 4 KiB (> 256 max_buffered_chunks), pacing briefly so active reader drains
                total_chunks = 320
                chunk_data = b"x" * 4096
                for i in range(total_chunks):
                    conn.send_stream_chunk(20, chunk_data)
                    if i % 64 == 63:
                        time.sleep(0.01)
                conn.send_json({"event": "stream_close", "stream_id": 20, "ok": True})

                self.assertTrue(stream_done.wait(timeout=3.0))
                self.assertEqual(received_chunks[0], total_chunks)
                self.assertEqual(received_bytes[0], total_chunks * len(chunk_data))
            finally:
                client.close()

    def test_byte_budget_overflow_and_fast_reject_when_queue_full(self) -> None:
        terminated = []

        class _StubClient:
            def _terminate_inbound_stream(self, stream: InboundStream, code: str, reason: str) -> None:
                terminated.append((stream.stream_id, code, reason))

        # 1. Byte budget overflow via _try_push_chunk
        s = InboundStream(
            _StubClient(),  # type: ignore[arg-type]
            stream_id=30,
            src="dev/a",
            channel="files",
            meta={},
            max_buffered_chunks=100,
            max_buffered_bytes=1024,
        )
        self.assertTrue(s._try_push_chunk(b"a" * 512))
        self.assertTrue(s._try_push_chunk(b"b" * 512))
        self.assertFalse(s._try_push_chunk(b"c"))
        self.assertTrue(s.is_finished)
        with self.assertRaises(ConnektError) as ctx:
            list(s)
        self.assertEqual(ctx.exception.code, "STREAM_CANCELLED")

        # 2. Fast reject() when queue is full wakes blocked _push_chunk immediately
        s2 = InboundStream(
            _StubClient(),  # type: ignore[arg-type]
            stream_id=32,
            src="dev/a",
            channel="files",
            meta={},
            max_buffered_chunks=2,
        )
        s2._push_chunk(b"1")
        s2._push_chunk(b"2")
        done = threading.Event()
        t = threading.Thread(target=lambda: (s2._push_chunk(b"3"), done.set()), daemon=True)
        t.start()
        time.sleep(0.03)
        self.assertFalse(done.is_set())
        s2.reject("denied")
        self.assertTrue(done.wait(timeout=1.0))
        self.assertEqual(terminated, [(32, "STREAM_REJECTED", "denied")])


if __name__ == "__main__":
    unittest.main()
