"""Real PC client for the Web SDK interoperability test."""

import queue
import sys

from connekt_hub._control import ControlConnection


def verify(url, peer_id):
    inbox = queue.Queue()

    def receive(stream):
        inbox.put((stream.src, stream.meta, b"".join(chunk.bytes for chunk in stream)))

    with ControlConnection(url) as client:
        channel = client.channel("interop")
        channel.on_request(lambda request: request.bytes[::-1])
        channel.on_stream(receive)
        # The open follows both registrations on the same control socket. The
        # round trip therefore also confirms registration before the HTTP request.
        payload = bytes(range(256)) * 513 + b"\x00\xff"
        meta = {"filename": "test.bin", "size": str(len(payload))}
        with channel.open_stream(peer_id, meta) as stream:
            stream.write(payload)
        if inbox.get(timeout=5) != (peer_id, meta, payload):
            raise AssertionError("binary round trip changed the source, metadata or content")

        request = b"\xff\x00\xfe\x80abc"
        reply = channel.request_to(peer_id, request, timeout_ms=5000)
        if reply.bytes != request[::-1]:
            raise AssertionError("nested request returned the wrong bytes")


if __name__ == "__main__":
    verify(*sys.argv[1:])
