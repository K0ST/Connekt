import CryptoKit
import Foundation
import XCTest
@testable import ConnektClient

final class FileTransferTests: XCTestCase {
    func testPortableNamesAndFileIdentitiesCountUtf8Bytes() async {
        let nameLimit = String(repeating: "\u{56fe}", count: 85)
        let idLimit = String(repeating: "\u{1f4f7}", count: 64)
        XCTAssertTrue(validFileName(nameLimit))
        XCTAssertTrue(validFileID(idLimit))
        XCTAssertTrue(validFileID("\u{200b}"))
        for value in [idLimit + "a", String(repeating: "\u{56fe}", count: 100), "\u{3000}", "\u{85}"] {
            XCTAssertFalse(validFileID(value))
        }
        for value in ["cOn.txt", "PRN", "aUx.bin", "Nul", "COM1", "lPT9.tar.gz", "\u{3000}",
                      nameLimit + "a", "name.", "name ", "a\u{1f}b", "a\u{7f}b", "a\u{9f}b"] {
            XCTAssertFalse(validFileName(value), value)
        }
        for value in [".con", "com0", "COM10.txt", "lpt1a", "console.txt", "a\u{200d}b"] {
            XCTAssertTrue(validFileName(value), value)
        }
        let inbox = FileInbox(slots: FileSlots()) { file in
            XCTAssertEqual(file.id, idLimit)
            XCTAssertEqual(file.name, nameLimit)
            await file.reject("reached handler")
        }
        let over = idLimit + "x"
        for (id, attempt) in [(over, idLimit), (idLimit, over)] {
            let reply = await inbox.respond("pc", FileCommand(op: "offer", id: id, attempt: attempt, name: nameLimit))
            XCTAssertEqual(reply.status, "failed")
        }
        var offer = FileCommand(op: "offer", id: idLimit, attempt: idLimit, name: "CON.txt")
        let rejected = await inbox.respond("pc", offer)
        XCTAssertEqual(rejected.reason, "Invalid file offer")
        offer.name = nameLimit
        let boundary = await inbox.respond("pc", offer)
        XCTAssertEqual(boundary.reason, "reached handler")
        let client = ConnektClient(config: .init())
        do {
            _ = try await client.channel("files").sendFileTo(
                ["a", "b"], URL(fileURLWithPath: "/unused"), options: .init(id: over)
            )
            XCTFail("Invalid file ID must fail before scheduling recipients")
        } catch {
            XCTAssertEqual((error as? ConnektError)?.code, .invalidRequest)
        }
    }

    func testWholeFileRequestCountsEncodedBytesIncludingMime() async throws {
        var offer = FileCommand(op: "offer", id: "f", attempt: "a", name: "x", mime: "")
        let remaining = maxFileRequestBytes - (try offer.requestPayload()).size
        offer.mime = String(repeating: "a", count: remaining)
        XCTAssertEqual(try offer.requestPayload().size, maxFileRequestBytes)
        offer.mime?.append("b")
        XCTAssertThrowsError(try offer.requestPayload()) { error in
            XCTAssertEqual((error as? ConnektError)?.code, .invalidRequest)
        }
        let source = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data().write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }
        let client = ConnektClient(config: .init())
        do {
            _ = try await client.channel("files").sendFile(source, options: .init(mime: offer.mime))
            XCTFail("Oversized offer must fail before trying the offline peer")
        } catch {
            XCTAssertEqual((error as? ConnektError)?.code, .invalidRequest)
        }
    }

    func testOfferMetaRequiresAStringMapWithinUtf8Budget() async throws {
        let base = #"{"op":"offer","id":"file","attempt":"a","name":"sample""#
        let oldOffer = try Payload.of(base + "}").json(FileCommand.self)
        XCTAssertEqual(oldOffer.meta, [:])
        for invalid in ["null", "[]", #"{"a":1}"#, #"{"a":true}"#, #"{"a":{}}"#] {
            XCTAssertThrowsError(try Payload.of(base + #","meta":"# + invalid + "}").json(FileCommand.self))
        }
        var offer = oldOffer
        let max = ["a": String(repeating: "\u{1F4BE}", count: 2045) + "////"]
        offer.meta = max
        XCTAssertTrue(validFileMeta(max))
        let payload = try Payload.json(offer, encoder: fileEncoder())
        XCTAssertEqual(try payload.json(FileCommand.self).meta, max)
        let inbox = FileInbox(slots: FileSlots()) { file in
            XCTAssertEqual(file.meta, max)
            await file.reject("received")
        }
        offer.meta["a"]! += "x"
        let invalid = await inbox.respond("pc", offer)
        XCTAssertEqual(invalid.reason, "Invalid file offer")
        let valid = await inbox.respond("pc", try payload.json(FileCommand.self))
        XCTAssertEqual(valid.reason, "received")

        let client = ConnektClient(config: .init())
        let channel = client.channel("files")
        do {
            _ = try await channel.sendFileTo(["a", "b"], URL(fileURLWithPath: "/unused"), options: .init(meta: offer.meta))
            XCTFail("Oversized meta must fail before starting any transfer")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .invalidRequest)
        }
    }

    func testStorageErrorsArePortableAndDoNotLeakLocalPaths() async throws {
        for (number, expected): (Int32, ErrorCode) in [
            (EACCES, .permissionDenied), (ENOSPC, .insufficientStorage),
            (ENOTSUP, .storageUnsupported), (ENOENT, .destinationUnavailable)
        ] {
            let local = NSError(domain: NSPOSIXErrorDomain, code: Int(number), userInfo: [NSFilePathErrorKey: "/private/path"])
            let code = fileStorageCode(local)
            XCTAssertEqual(code, expected)
            let failure = FileReply(status: "failed", reason: code.rawValue).failure
            XCTAssertEqual(failure, ConnektError(expected, expected.rawValue))
        }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let target = root.appendingPathComponent("local")
        let inbox = FileInbox(slots: FileSlots()) { file in try await file.saveAs(target) }
        var offer = FileCommand(op: "offer", id: "file", attempt: "a", name: "sample", size: 0)
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        // Another writer creates this file after we accepted the offer but before commit.
        try Data([1, 2, 3]).write(to: target)
        let stream = InboundStream(streamId: 2, src: "pc", channel: "t",
            meta: ["file": "1", "id": "file", "attempt": "a"]) { _, _, _ in XCTFail() }
        stream.finish()
        await inbox.receive(stream)
        let commit = FileCommand(op: "commit", id: "file", attempt: "a", size: 0, sha256: fileDigest(SHA256()))
        let failed = await inbox.respond("pc", commit)
        XCTAssertEqual(failed.status, "failed")
        XCTAssertEqual(failed.reason, "DESTINATION_UNAVAILABLE")
        offer = FileCommand(op: "offer", id: "file", attempt: "b", name: "sample", size: 0)
        let conflict = await inbox.respond("pc", offer)
        XCTAssertEqual(conflict.status, "failed")
        XCTAssertEqual(conflict.reason, "DESTINATION_UNAVAILABLE")
        XCTAssertEqual(try Data(contentsOf: target), Data([1, 2, 3]))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path), ["local"])
    }

    func testDefaultInboxReturnsVerifiedLocalURL() async throws {
        let name = UUID().uuidString + ".bin"
        let base = try XCTUnwrap(FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first)
        let target = base.appendingPathComponent("Connekt/Inbox").appendingPathComponent(name)
        defer { try? FileManager.default.removeItem(at: target) }
        let saved = expectation(description: "Verified save")
        let inbox = FileInbox(slots: FileSlots()) { file in
            let url = try await file.save(maxBytes: 0)
            XCTAssertEqual(url.path, target.path)
            XCTAssertEqual(try Data(contentsOf: url), Data())
            saved.fulfill()
        }
        let offer = FileCommand(op: "offer", id: "file", attempt: "a", name: name, size: 0)
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        let stream = InboundStream(streamId: 2, src: "pc", channel: "t",
            meta: ["file": "1", "id": "file", "attempt": "a"]) { _, _, _ in XCTFail() }
        stream.finish()
        await inbox.receive(stream)
        let commit = FileCommand(op: "commit", id: "file", attempt: "a", size: 0, sha256: fileDigest(SHA256()))
        let result = await inbox.respond("pc", commit)
        XCTAssertEqual(result.name, name)
        await fulfillment(of: [saved], timeout: 3)
    }

    func testVerifiedCommitIsIdempotentAndRejectsWrongSourceOrDigest() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let inbox = FileInbox(slots: FileSlots()) { file in
            try await file.saveTo(root, maxBytes: 4)
        }
        let src = "test:a"
        let sha = fileDigest(SHA256())
        for (id, attempt, badHash) in [("file", "one", true), ("file", "two", false), ("other", "three", false)] {
            let offer = FileCommand(op: "offer", id: id, attempt: attempt, name: "x.bin", size: 0)
            let accepted = await inbox.respond(src, offer)
            XCTAssertEqual(accepted.status, "accepted")
            let commit = FileCommand(op: "commit", id: id, attempt: attempt, size: 0,
                                     sha256: badHash ? "wrong" : sha)
            let early = await inbox.respond(src, commit)
            XCTAssertEqual(early.status, "receiving")
            let wrongSource = await inbox.respond("test:b", commit)
            XCTAssertEqual(wrongSource.status, "unknown")
            let stream = InboundStream(streamId: 2, src: src, channel: "t",
                meta: ["file": "1", "id": id, "attempt": attempt]) { _, _, _ in XCTFail() }
            stream.finish()
            await inbox.receive(stream)
            let result = await inbox.respond(src, commit)
            XCTAssertEqual(result.status, badHash ? "failed" : "saved")
            let replay = await inbox.respond(src, commit)
            XCTAssertEqual(result.name, replay.name)
            var changed = commit
            changed.sha256 = "changed"
            let mismatch = await inbox.respond(src, changed)
            XCTAssertEqual(mismatch.status, "failed")
            changed = commit
            changed.size = 1
            let sizeMismatch = await inbox.respond(src, changed)
            XCTAssertEqual(sizeMismatch.status, "failed")
            if !badHash {
                let retry = FileCommand(op: "offer", id: id, attempt: "retry", name: "x.bin", size: 0)
                let duplicate = await inbox.respond(src, retry)
                XCTAssertEqual(duplicate.status, "rejected")
                XCTAssertEqual(duplicate.reason, "File ID already saved")
                let original = await inbox.respond(src, commit)
                XCTAssertEqual(original.status, "saved")
                XCTAssertEqual(original.name, result.name)
            }
        }
        let files = try FileManager.default.contentsOfDirectory(atPath: root.path)
        XCTAssertEqual(Set(files), ["x.bin", "x (1).bin"])
    }

    func testChangedOfferCannotReuseAnActiveOrCompletedDecision() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let inbox = FileInbox(slots: FileSlots()) { file in try await file.saveTo(root) }
        let offer = FileCommand(op: "offer", id: "file", attempt: "a", name: "x", size: 0,
                                mime: "text/plain", meta: ["scope": "first"])
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        var conflict = offer
        conflict.meta = ["scope": "second"]
        let mismatch = await inbox.respond("pc", conflict)
        XCTAssertEqual(mismatch.status, "failed")
        let stream = InboundStream(streamId: 2, src: "pc", channel: "t",
            meta: ["file": "1", "id": "file", "attempt": "a"]) { _, _, _ in XCTFail() }
        stream.finish()
        await inbox.receive(stream)
        let commit = FileCommand(op: "commit", id: "file", attempt: "a", size: 0, sha256: fileDigest(SHA256()))
        let saved = await inbox.respond("pc", commit)
        XCTAssertEqual(saved.status, "saved")
        let changedAfterSave = await inbox.respond("pc", conflict)
        XCTAssertEqual(changedAfterSave.status, "failed")
        let replay = await inbox.respond("pc", offer)
        XCTAssertEqual(replay.status, "saved")
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path), ["x"])
    }

    func testCompletedIDsAreScopedToSenderChannelAndSession() async {
        let slots = FileSlots()
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let inbox = FileInbox(slots: slots) { file in try await file.saveTo(root) }
        let other = FileInbox(slots: slots) { file in await file.reject("other channel") }
        let offer = FileCommand(op: "offer", id: "file", attempt: "a", name: "first", size: 0)
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        let stream = InboundStream(streamId: 2, src: "pc", channel: "t",
            meta: ["file": "1", "id": "file", "attempt": "a"]) { _, _, _ in XCTFail() }
        stream.finish()
        await inbox.receive(stream)
        let commit = FileCommand(op: "commit", id: "file", attempt: "a", size: 0, sha256: fileDigest(SHA256()))
        let saved = await inbox.respond("pc", commit)
        XCTAssertEqual(saved.status, "saved")
        let retry = FileCommand(op: "offer", id: "file", attempt: "b", name: "second", size: 0)
        let anotherChannel = await other.respond("pc", retry)
        XCTAssertEqual(anotherChannel.reason, "other channel")
        let anotherSender = await inbox.respond("peer", retry)
        XCTAssertEqual(anotherSender.status, "accepted")
        await inbox.reset(0)
        let nextSession = await inbox.respond("pc", retry)
        XCTAssertEqual(nextSession.status, "accepted")
        await inbox.shutdown()
    }

    func testNameAndLimitChecksAndCancellingAnAcceptedOffer() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let inbox = FileInbox(slots: FileSlots()) { file in try await file.saveTo(root, maxBytes: 8) }
        var offer = FileCommand(op: "offer", id: "f", attempt: "a", name: "../file", size: 0)
        let invalid = await inbox.respond("pc", offer)
        XCTAssertEqual(invalid.status, "rejected")
        offer.name = "file"
        offer.size = 9
        let tooLarge = await inbox.respond("pc", offer)
        XCTAssertEqual(tooLarge.status, "rejected")
        offer = FileCommand(op: "offer", id: "f", attempt: "b", name: "file")
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        let cancel = FileCommand(op: "cancel", id: "f", attempt: "b")
        let cancelled = await inbox.respond("pc", cancel)
        XCTAssertEqual(cancelled.status, "cancelled")
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: root.path).isEmpty)
    }

    func testConcurrentOfferAndSessionCloseDoNotLeakTemporaryFiles() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let slots = FileSlots()
        let inbox = FileInbox(slots: slots) { file in try await file.saveTo(root) }
        let offer = FileCommand(op: "offer", id: "f", attempt: "a", name: "x", size: 1)
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        let other = FileCommand(op: "offer", id: "g", attempt: "b", name: "y", size: 1)
        let queued = await inbox.respond("pc", other)
        XCTAssertEqual(queued.status, "queued")
        await inbox.reset(0)
        let previous = await inbox.respond("pc", FileCommand(op: "progress", id: "f", attempt: "a"))
        XCTAssertEqual(previous.status, "unknown")
        let next = await inbox.respond("pc", other)
        XCTAssertEqual(next.status, "accepted")
        await inbox.shutdown()
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: root.path).isEmpty)
    }

    func testReceiverRefusesBytesBeyondUnacknowledgedWindow() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let inbox = FileInbox(slots: FileSlots()) { file in try await file.saveTo(root) }
        let offer = FileCommand(op: "offer", id: "file", attempt: "a", name: "x.bin", size: fileWindow + 1)
        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.window, fileWindow)
        let stream = InboundStream(streamId: 2, src: "pc", channel: "t",
            meta: ["file": "1", "id": "file", "attempt": "a"]) { _, _, _ in }
        for _ in 0..<(Int(fileWindow) / defaultStreamChunkSize) {
            stream.pushChunk(Data(repeating: 1, count: defaultStreamChunkSize))
        }
        stream.pushChunk(Data([1]))
        stream.finish()
        await inbox.receive(stream)
        let result = await inbox.respond("pc", FileCommand(op: "progress", id: "file", attempt: "a"))
        XCTAssertEqual(result.status, "failed")
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: root.path).isEmpty)
    }

    func testCancellingSamePeerWaiterDoesNotLeakSlot() async throws {
        let slots = FileSlots()
        try await slots.acquire("x")
        let pending = Task { try await slots.acquire("x") }
        pending.cancel()
        do {
            try await pending.value
            XCTFail("Expected cancellation")
        } catch is CancellationError {}
        await slots.release("x")
        let acquired = await slots.tryAcquire("x")
        XCTAssertTrue(acquired)
    }

    func testMultipathSavePreservesCancellationErrorInsteadOfDestinationUnavailable() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ck-mp-cancel-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let savedError = expectation(description: "Save threw streamCancelled")
        let inbox = FileInbox(slots: FileSlots()) { file in
            do {
                _ = try await file.saveTo(root)
                XCTFail("Expected cancellation error")
            } catch let err as ConnektError {
                XCTAssertEqual(err.code, .streamCancelled)
                savedError.fulfill()
            } catch {
                XCTFail("Unexpected error: \(error)")
            }
        }
        let fp = "fp1:" + String(repeating: "a", count: 64)
        var offer = FileCommand(op: "offer", id: "mp-c1", attempt: "a1", name: "big.bin", size: resumeMinFileBytes)
        offer.multipath = true
        offer.fingerprint = fp
        offer.chunkSize = 256 * 1024

        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        XCTAssertEqual(accepted.multipath, true)

        let cancelled = await inbox.respond("pc", FileCommand(op: "cancel", id: "mp-c1", attempt: "a1"))
        XCTAssertEqual(cancelled.status, "cancelled")
        await fulfillment(of: [savedError], timeout: 3)
    }

    func testMultipathCommitReentrancyAndPostCancelDoesNotPublish() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ck-mp-commit-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let size = Int(resumeMinFileBytes)
        let content = Data(repeating: 0x5A, count: size)
        var sha = SHA256()
        sha.update(data: content)
        let digest = fileDigest(sha)
        let fp = try fastFingerprintBytes(totalSize: Int64(size)) { off, len in
            content.subdata(in: Int(off)..<(Int(off) + len))
        }

        let inbox = FileInbox(slots: FileSlots()) { file in
            _ = try? await file.saveTo(root)
        }
        var offer = FileCommand(op: "offer", id: "mp-r1", attempt: "a1", name: "item.bin", size: Int64(size))
        offer.multipath = true
        offer.fingerprint = fp
        offer.chunkSize = size

        let accepted = await inbox.respond("pc", offer)
        XCTAssertEqual(accepted.status, "accepted")
        XCTAssertEqual(accepted.receiverWindow, 2 * 1024 * 1024)
        let repeated = await inbox.respond("pc", offer)
        XCTAssertEqual(repeated.receiverWindow, accepted.receiverWindow)

        // Open a multipath worker stream, write all bytes, but keep stream open (not EOF yet).
        let stream = InboundStream(
            streamId: 2,
            src: "pc",
            channel: "t",
            meta: ["file": "1", "mp": "1", "id": "mp-r1", "attempt": "a1", "_mp_group": "lan"]
        ) { _, _, _ in }

        let rxTask = Task { await inbox.receive(stream) }
        var block = encodeBlockHeader(offset: 0, length: size)
        block.append(content)
        var pos = 0
        while pos < block.count {
            let end = min(pos + defaultStreamChunkSize, block.count)
            stream.pushChunk(block.subdata(in: pos..<end))
            pos = end
        }

        // Wait until all bytes are written while worker is still open (mpWorkerCount == 1).
        let deadline = Date().addingTimeInterval(3)
        while Date() < deadline {
            let prog = await inbox.respond("pc", FileCommand(op: "progress", id: "mp-r1", attempt: "a1"))
            if prog.bytes == Int64(size) { break }
            try await Task.sleep(nanoseconds: 10_000_000)
        }

        let progress = await inbox.respond("pc", FileCommand(op: "progress", id: "mp-r1", attempt: "a1"))
        XCTAssertEqual(progress.bytes, Int64(size))
        let commitCmd = FileCommand(op: "commit", id: "mp-r1", attempt: "a1", size: Int64(size), sha256: digest)
        // Start first commit which suspends in waitWorkersDrained().
        let firstCommit = Task { await inbox.respond("pc", commitCmd) }
        try await Task.sleep(nanoseconds: 30_000_000)

        // Duplicate concurrent commit must see mpCommitting == true and return "receiving" immediately.
        let dupReply = await inbox.respond("pc", commitCmd)
        XCTAssertEqual(dupReply.status, "receiving")
        XCTAssertEqual(dupReply.bytes, Int64(size))

        // Cancel while firstCommit is suspended in waitWorkersDrained().
        let cancelReply = await inbox.respond("pc", FileCommand(op: "cancel", id: "mp-r1", attempt: "a1"))
        XCTAssertEqual(cancelReply.status, "cancelled")

        let firstReply = await firstCommit.value
        XCTAssertEqual(firstReply.status, "cancelled")
        await rxTask.value

        // Final file MUST NOT have been published after cancellation.
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent("item.bin").path))
    }

    func testWithFileTimeoutTimesOutWedgedOperation() async {
        do {
            _ = try await withFileTimeout(ms: 60, message: "wedged") {
                try await Task.sleep(nanoseconds: 5_000_000_000)
                return 1
            }
            XCTFail("Expected timeout")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .timeout)
            XCTAssertEqual(err.message, "wedged")
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    func testSinglePeerProgressCancelThrowsStreamCancelledAndMultiPeerParentCancelThrowsCancellationError() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ck-cancel-parity-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("tiny.bin")
        try Data([1, 2, 3]).write(to: source)

        let client = ConnektClient(config: .init())
        let channel = client.channel("files")

        // Single-peer cancel via progress.cancel() must convert to ConnektError(.streamCancelled).
        do {
            _ = try await channel.sendFileTo("peer-a", source, options: FileSendOptions { progress in
                if progress.stage == .queued {
                    progress.cancel()
                }
            })
            XCTFail("Expected ConnektError(.streamCancelled)")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        } catch {
            XCTFail("Expected ConnektError(.streamCancelled), got \(error)")
        }

        // Multi-peer outer Task cancellation must rethrow CancellationError instead of swallowing as FileResult.
        let task = Task {
            try await withTaskCancellationHandler {
                try await channel.sendFileTo(["peer-a", "peer-b"], source, options: FileSendOptions(timeoutMs: 5_000))
            } onCancel: {}
        }
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("Expected CancellationError when parent task is cancelled")
        } catch is CancellationError {
            // Expected
        } catch {
            XCTFail("Expected CancellationError, got \(error)")
        }
    }
}

#if os(macOS)
extension IntegrationTests {
    func testReusedOptionsGenerateOneIDPerSendAcrossRecipients() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("source")
        let data = Data([1, 2, 3])
        try data.write(to: source)
        var cfg = ConnektConfig()
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.lan = LanConfig(url: try launchHub())
        let sender = ConnektClient(config: cfg), first = ConnektClient(config: cfg), second = ConnektClient(config: cfg)
        let clients = [sender, first, second]
        let subscriptions = [first, second].enumerated().map { index, client in
            client.channel("files").onFile { file in
                try await file.saveAs(root.appendingPathComponent("\(index)-\(file.id)"))
            }
        }
        clients.forEach { $0.start() }
        defer {
            subscriptions.forEach { $0.cancel() }
            clients.forEach { $0.stop() }
        }
        try await waitUntil(timeoutSec: 5) { clients.allSatisfy { $0.peers.count == 3 } }
        let channel = sender.channel("files")
        let options = FileSendOptions()
        XCTAssertNil(options.id)
        let targets = [first.peerId, second.peerId]
        var ids = Set<String>()
        for _ in 0..<2 {
            let results = try await channel.sendFileTo(targets, source, options: options)
            XCTAssertEqual(results.map(\.status), [.saved, .saved])
            let id = try XCTUnwrap(results.first?.receipt?.id)
            XCTAssertTrue(ids.insert(id).inserted)
            XCTAssertEqual(results.last?.receipt?.id, id)
            for i in 0..<2 {
                XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent("\(i)-\(id)")), data)
            }
        }
        let explicit = FileSendOptions(id: "selected")
        let receipt = try await channel.sendFileTo(first.peerId, source, options: explicit)
        XCTAssertEqual(receipt.id, "selected")
        let repeated = try await channel.sendFileTo([first.peerId], source, options: explicit)
        XCTAssertEqual(repeated.first?.status, .rejected)
    }

    func testPerTransferMaxBytesPerSecOverridesSessionLimit() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("paced.bin")
        let data = Data(repeating: 0x42, count: 192 * 1024)
        try data.write(to: source)

        let url = try launchHub()
        var senderCfg = ConnektConfig()
        senderCfg.transports = [.lan]
        senderCfg.advanced.enableLanDiscovery = false
        senderCfg.advanced.rememberLastLanUrl = false
        senderCfg.advanced.maxTransferBytesPerSec = 16 * 1024
        senderCfg.lan = LanConfig(url: url)

        var receiverCfg = ConnektConfig()
        receiverCfg.transports = [.lan]
        receiverCfg.advanced.enableLanDiscovery = false
        receiverCfg.advanced.rememberLastLanUrl = false
        receiverCfg.lan = LanConfig(url: url)

        let sender = ConnektClient(config: senderCfg)
        let receiver = ConnektClient(config: receiverCfg)
        let inbox = receiver.channel("paced").onFile { file in
            try await file.saveAs(root.appendingPathComponent("out-\(file.id)"))
        }
        sender.start()
        receiver.start()
        defer {
            inbox.cancel()
            sender.stop()
            receiver.stop()
        }
        try await waitUntil(timeoutSec: 5) { sender.peers.count == 2 && receiver.peers.count == 2 }

        let channel = sender.channel("paced")

        // Override tight 16 KiB/s session limit with 0 (unlimited) for a single transfer.
        let unlimitedStart = ProcessInfo.processInfo.systemUptime
        let r1 = try await channel.sendFileTo(
            receiver.peerId, source,
            options: FileSendOptions(id: "unlimited", maxBytesPerSec: 0)
        )
        let unlimitedElapsed = ProcessInfo.processInfo.systemUptime - unlimitedStart
        XCTAssertEqual(r1.size, Int64(data.count))
        XCTAssertLessThan(unlimitedElapsed, 2.5, "maxBytesPerSec: 0 should bypass tight session rate limit")

        // Override with explicit 128 KiB/s cap: 192 KiB exceeds the 128 KiB initial burst by 64 KiB (~0.5s).
        let throttledStart = ProcessInfo.processInfo.systemUptime
        let r2 = try await channel.sendFileTo(
            receiver.peerId, source,
            options: FileSendOptions(id: "throttled", maxBytesPerSec: 128 * 1024)
        )
        let throttledElapsed = ProcessInfo.processInfo.systemUptime - throttledStart
        XCTAssertEqual(r2.size, Int64(data.count))
        XCTAssertGreaterThanOrEqual(throttledElapsed, 0.35, "Per-transfer maxBytesPerSec should pace writes")
    }

    func testCancelOneRecipientWhileQueuedAndWhileSending() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("source")
        let data = Data(repeating: 33, count: 512 * 1024)
        try data.write(to: source)
        var cfg = ConnektConfig()
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.lan = LanConfig(url: try launchHub())
        let sender = ConnektClient(config: cfg)
        let first = ConnektClient(config: cfg), second = ConnektClient(config: cfg)
        let clients = [sender, first, second]
        let subscriptions = [
            first.channel("fanout").onFile { file in try await file.saveAs(root.appendingPathComponent("cancelled")) },
            second.channel("fanout").onFile { file in try await file.saveAs(root.appendingPathComponent(file.id)) },
        ]
        clients.forEach { $0.start() }
        defer {
            subscriptions.forEach { $0.cancel() }
            clients.forEach { $0.stop() }
        }
        try await waitUntil(timeoutSec: 5) { clients.allSatisfy { $0.peers.count == 3 } }
        for stage in [FileProgress.Stage.queued, .sending] {
            let options = FileSendOptions(id: stage.rawValue) { progress in
                if progress.peerId == first.peerId, progress.stage == stage, stage == .queued || progress.bytes > 0 {
                    progress.cancel()
                    progress.cancel()
                }
            }
            let results = try await sender.channel("fanout").sendFileTo(
                [first.peerId, second.peerId], source, options: options
            )
            XCTAssertEqual(results.map(\.status), [.cancelled, .saved])
            XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent(stage.rawValue)), data)
        }
        try await waitUntil(timeoutSec: 3) {
            let contents = try? FileManager.default.contentsOfDirectory(atPath: root.path)
            let store = root.appendingPathComponent(".connekt-ios-resume-v1")
            let checkpointFiles = try? FileManager.default.contentsOfDirectory(atPath: store.path)
            return Set(contents ?? []) == ["queued", "sending", "source", store.lastPathComponent]
                && checkpointFiles == ["owner"]
        }
    }

    func testFilesOverHubWithMixedRecipientsAndConcurrentReverseSend() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("sample.bin")
        let data = Data(repeating: 37, count: 513 * 1024 + 1)
        try data.write(to: source)
        var cfg = ConnektConfig()
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.lan = LanConfig(url: try launchHub())
        let a = ConnektClient(config: cfg), b = ConnektClient(config: cfg), c = ConnektClient(config: cfg)
        let ca = a.channel("files"), cb = b.channel("files")
        let subscriptions = [
            ca.onFile { file in
                XCTAssertEqual(file.meta, [:])
                let url = try await file.saveAs(root.appendingPathComponent("a.bin"))
                XCTAssertEqual(url.lastPathComponent, "a.bin")
            },
            cb.onFile { file in
                XCTAssertEqual(file.meta, ["batch": "folder/item"])
                try await file.saveAs(root.appendingPathComponent("b.bin"))
            },
            c.channel("files").onFile { file in await file.reject("Not now") },
            cb.onRequest { req in req.payload },
            cb.onStream { _ in XCTFail("File reached raw handler") },
        ]
        let clients = [a, b, c]
        clients.forEach { $0.start() }
        defer {
            subscriptions.forEach { $0.cancel() }
            clients.forEach { $0.stop() }
        }
        try await waitUntil(timeoutSec: 5) { clients.allSatisfy { $0.peers.count == 3 } }
        async let reverse = cb.sendFileTo(a.peerId, source)
        async let results = ca.sendFileTo([b.peerId, c.peerId, b.peerId], source, options: .init(meta: ["batch": "folder/item"]))
        let echo = try await ca.requestTo(b.peerId, "test")
        XCTAssertEqual(echo.text, "test")
        let (receipt, group) = try await (reverse, results)
        XCTAssertEqual(receipt.name, "a.bin")
        XCTAssertEqual(group.map(\.status), [.saved, .rejected])
        XCTAssertEqual(group.map(\.peerId), [b.peerId, c.peerId])
        XCTAssertEqual(receipt.sha256, group.first?.receipt?.sha256)
        let conflict = try await ca.sendFileTo([b.peerId], source, options: .init(meta: ["batch": "folder/item"]))
        XCTAssertEqual(conflict.first?.status, .failed)
        XCTAssertEqual(conflict.first?.error?.code, .destinationUnavailable)
        for name in ["sample.bin", "a.bin", "b.bin"] {
            XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent(name)), data)
        }
    }
}
#endif

extension FileTransferTests {
    func testLongCollisionNamesPreserveExtensionAndUtf8Bound() {
        for base in [String(repeating: "a", count: 251), String(repeating: "\u{5BB6}", count: 83)] {
            let name = base + ".bin"
            for i in [1, 10, 999] {
                let collision = collisionFileName(name, index: i)
                XCTAssertTrue(validFileName(collision))
                XCTAssertTrue(collision.hasSuffix(" (\(i)).bin"))
                XCTAssertLessThanOrEqual(collision.utf8.count, 255)
            }
        }
        XCTAssertEqual(collisionFileName(".profile", index: 1), ".profile (1)")
    }
}

#if os(macOS)
extension IntegrationTests {
    func testContinuouslyQueuedFileOfferExpiresAndReleasesSenderSlot() async throws {
        let source = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data([42]).write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }
        var config = ConnektConfig()
        config.transports = [.lan]
        config.lan = LanConfig(url: try launchHub())
        config.advanced.enableLanDiscovery = false
        let a = ConnektClient(config: config, ephemeralIdentity: true)
        let b = ConnektClient(config: config, ephemeralIdentity: true)
        a.start(); b.start()
        defer { a.stop(); b.stop() }
        try await waitUntil(timeoutSec: 5) { a.peers.count == 2 && b.peers.count == 2 }
        let ch = b.channel(fileChannelPrefix + "busy")
        let busy = ch.onRequest { _ in try Payload.json(FileReply(status: "queued")) }
        let began = ProcessInfo.processInfo.systemUptime
        do {
            _ = try await a.channel("busy").sendFileTo(b.peerId, source, options: FileSendOptions(timeoutMs: 100))
            XCTFail("Continuously queued offer must expire")
        } catch let err as ConnektError { XCTAssertEqual(err.code, .timeout) }
        XCTAssertLessThan(ProcessInfo.processInfo.systemUptime - began, 3)
        busy.cancel()
        let sub = ch.onRequest { _ in try Payload.json(FileReply(status: "rejected")) }
        defer { sub.cancel() }
        do {
            _ = try await a.channel("busy").sendFileTo(b.peerId, source)
            XCTFail("Expected explicit rejection")
        } catch let err as ConnektError { XCTAssertEqual(err.code, .streamRejected) }
    }
}
#endif

extension FileTransferTests {
    func testReceivedFileProgressUsesActualHopAndDeduplicatesAcrossGroups() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let saved = expectation(description: "verified saved progress")
        let content = Data(repeating: 3, count: Int(resumeMinFileBytes))
        let size = Int64(content.count)
        let digest = SHA256.hash(data: content).map { String(format: "%02x", $0) }.joined()
        let inbox = FileInbox(slots: FileSlots()) { file in
            _ = try await file.saveTo(root) { progress in
                if progress.stage == .saved {
                    XCTAssertEqual(progress.byPath["lan"]?.bytes, size - 32_768)
                    XCTAssertEqual(progress.byPath["usb"]?.bytes, 32_768)
                    XCTAssertEqual(progress.bytes, size)
                    saved.fulfill()
                }
            }
        }
        var offer = FileCommand(op: "offer", id: "route", attempt: "first", name: "item.bin", size: size)
        offer.multipath = true
        offer.verifyProgress = true
        offer.fingerprint = try fastFingerprintBytes(totalSize: size) { offset, count in content.subdata(in: Int(offset)..<(Int(offset) + count)) }
        let accepted = await inbox.respond("source", offer)
        XCTAssertEqual(accepted.verifyProgress, true)
        let input = InboundStream(streamId: 2, src: "source", channel: "files", meta: ["file":"1", "mp":"1", "id":"route", "attempt":"first", "_mp_group":"usb"]) { _, _, _ in }
        input.pushChunk(encodeBlockHeader(offset: 0, length: content.count), receivedGroup: "usb")
        var offset = 0
        while offset < content.count {
            let end = min(content.count, offset + 32_768)
            input.pushChunk(content.subdata(in: offset..<end), receivedGroup: offset == 0 ? "usb" : "lan")
            offset = end
        }
        // A second worker may complete the same block after a handoff.
        input.pushChunk(encodeBlockHeader(offset: 0, length: content.count), receivedGroup: "lan")
        for start in stride(from: 0, to: content.count, by: defaultStreamChunkSize) {
            let end = min(content.count, start + defaultStreamChunkSize)
            input.pushChunk(content.subdata(in: start..<end), receivedGroup: "lan")
        }
        input.finish()
        await inbox.receive(input)
        let commit = FileCommand(op: "commit", id: "route", attempt: "first", size: size, sha256: digest)
        let reply = await inbox.respond("source", commit)
        XCTAssertEqual(reply.status, "saved")
        await fulfillment(of: [saved], timeout: 2)
        XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent("item.bin")), content)
    }
}

#if os(macOS)
extension IntegrationTests {
    func testFileConfirmationOnlyExtendsForNegotiatedGrowingVerification() async throws {
        let content = Data(repeating: 21, count: 512 * 1024)
        let size = Int64(content.count)
        let source = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try content.write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }
        actor Verification {
            var bytes = 0
            var hash = SHA256()
            func read(_ data: Data) -> (Int64, String?) {
                let end = min(data.count, bytes + 16 * 1024)
                hash.update(data: data[bytes..<end])
                bytes = end
                let digest = end == data.count ? fileDigest(hash) : nil
                return (Int64(end), digest)
            }
        }
        for mode in ["growing", "unchanged", "outOfBounds", "unnegotiated"] {
            // Each scenario has a fresh Hub: an intentionally unconfirmed transfer may retain a router slot.
            var config = ConnektConfig()
            config.transports = [.lan]
            config.lan = LanConfig(url: try launchHub())
            config.advanced.enableLanDiscovery = false
            let sender = ConnektClient(config: config, ephemeralIdentity: true)
            let receiver = ConnektClient(config: config, ephemeralIdentity: true)
            sender.start()
            receiver.start()
            defer { sender.stop(); receiver.stop() }
            try await waitUntil(timeoutSec: 5) { sender.peers.count == 2 && receiver.peers.count == 2 }
            let verification = Verification()
            let channel = receiver.channel(fileChannelPrefix + mode)
            let listener = channel.onRequest { req in
                let cmd = try req.payload.json(FileCommand.self)
                switch cmd.op {
                case "offer":
                    XCTAssertEqual(cmd.verifyProgress, true)
                    return try Payload.json(FileReply(status: "accepted", window: 65536, multipath: true,
                        verifyProgress: mode != "unnegotiated", completedRanges: [[0,size]]))
                case "commit":
                    let (bytes, digest) = await verification.read(content)
                    if let digest {
                        return try Payload.json(FileReply(status: "saved", id: cmd.id, name: "copy", size: size, sha256: digest))
                    }
                    let reported = mode == "unchanged" ? 0 : mode == "outOfBounds" ? size + 1 : bytes
                    return try Payload.json(FileReply(status: "receiving", bytes: size, verifiedBytes: reported))
                default:
                    return try Payload.json(FileReply(status: "receiving", bytes: size))
                }
            }
            defer { listener.cancel() }
            do {
                let result = try await sender.channel(mode).sendFileTo(receiver.peerId, source, options: FileSendOptions(timeoutMs: 200))
                XCTAssertEqual(mode, "growing")
                XCTAssertEqual(result.size, size)
            } catch let error as ConnektError {
                XCTAssertNotEqual(mode, "growing")
                XCTAssertEqual(error.code, .confirmationUnknown, "\(mode): \(error)")
            }
        }
    }
}
#endif

extension FileTransferTests {
    func testIndependentReceiversProtectActiveCheckpointsAndResumeAfterInterrupt() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = Data((0..<Int(resumeMinFileBytes)).map { UInt8($0 % 251) })
        let size = Int64(source.count)
        let chunk = defaultStreamChunkSize
        let name = "shared.bin"
        let channel = "shared"
        let fp = try fastFingerprintBytes(totalSize: size) { off, len in source.subdata(in: Int(off)..<(Int(off) + len)) }
        func receiver() -> FileInbox {
            FileInbox(channel: channel, slots: FileSlots()) { file in _ = try await file.saveTo(root) }
        }
        func offer(_ id: String, name: String) -> FileCommand {
            var command = FileCommand(op: "offer", id: id, attempt: id, name: name, size: size)
            command.multipath = true
            command.fingerprint = fp
            return command
        }
        func block(to inbox: FileInbox, id: String, start: Int, end: Int, announced: Int) async {
            let stream = InboundStream(streamId: 2, src: "pc", channel: channel, meta: ["file":"1", "mp":"1", "id":id, "attempt":id]) { _, _, _ in }
            stream.pushChunk(encodeBlockHeader(offset: Int64(start), length: announced))
            for p in stride(from: start, to: end, by: chunk) {
                stream.pushChunk(source.subdata(in: p..<min(p + chunk, end)))
            }
            stream.finish()
            await inbox.receive(stream)
        }
        let first = receiver()
        let second = receiver()
        let accepted = await first.respond("pc", offer("one", name: name))
        XCTAssertEqual(accepted.status, "accepted")
        // An interrupted worker has written bytes but cannot yet mark a complete block.
        await block(to: first, id: "one", start: 0, end: chunk, announced: chunk * 2)
        let managed = try ResumeCheckpointStore.managedDirectory(in: root)
        let (part, meta) = ResumeCheckpointStore.checkpointURLs(directory: managed, src: "pc", channel: channel, name: name, fingerprint: fp, totalSize: size)
        let contender = await second.respond("pc", offer("two", name: name))
        XCTAssertEqual(contender.reason, ErrorCode.queueFull.rawValue)
        ResumeCheckpointStore.cleanupExpired(directory: managed, lockDirectory: managed, maxAgeMs: -1)
        XCTAssertEqual(try Data(contentsOf: part), source.prefix(chunk))
        XCTAssertFalse(FileManager.default.fileExists(atPath: meta.path))
        // Another key can receive concurrently, even if cleanup sees an apparently expired checkpoint.
        let other = await second.respond("pc", offer("other", name: "other.bin"))
        XCTAssertEqual(other.status, "accepted")
        _ = await second.respond("pc", FileCommand(op: "cancel", id: "other", attempt: "other"))
        await block(to: first, id: "one", start: 0, end: chunk, announced: chunk)
        let record = try Data(contentsOf: meta)
        ResumeCheckpointStore.cleanupExpired(directory: managed, lockDirectory: managed, maxAgeMs: -1)
        XCTAssertEqual(try Data(contentsOf: meta), record)
        _ = await first.respond("pc", FileCommand(op: "interrupt", id: "one", attempt: "one"))
        let resumed = await second.respond("pc", offer("next", name: name))
        XCTAssertEqual(resumed.completedRanges, [[0,Int64(chunk)]])
        await block(to: second, id: "next", start: chunk, end: source.count, announced: source.count - chunk)
        let digest = SHA256.hash(data: source).map { String(format: "%02x", $0) }.joined()
        let saved = await second.respond("pc", FileCommand(op: "commit", id: "next", attempt: "next", size: size, sha256: digest))
        XCTAssertEqual(saved.status, "saved")
        XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent(name)), source)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: managed.path), ["owner"])
    }
}

extension FileTransferTests {
    func testLegacyCheckpointValidationWaitsForKeyOwnership() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let size = resumeMinFileBytes
        let fp = "fp1:" + String(repeating: "e", count: 64)
        let key = ResumeCheckpointStore.keyHash(src: "pc", channel: "old", name: "a.bin", fingerprint: fp, totalSize: size)
        let managed = try ResumeCheckpointStore.managedDirectory(in: root)
        let (part, meta) = ResumeCheckpointStore.checkpointURLs(directory: root, src: "pc", channel: "old", name: "a.bin", fingerprint: fp, totalSize: size)
        let bytes = Data(repeating: 5, count: 128)
        try bytes.write(to: part)
        ResumeCheckpointStore.save(metaURL: meta, src: "pc", channel: "old", name: "a.bin", fingerprint: fp, totalSize: size, ranges: [(0,128)])
        var record = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: meta)) as? [String:Any])
        record["updated_at_ms"] = 1
        let expired = try JSONSerialization.data(withJSONObject: record)
        try expired.write(to: meta)
        var owner: ResumeCheckpointLease? = try ResumeCheckpointLease(directory: managed, key: key)
        let receiver = FileInbox(channel: "old", slots: FileSlots()) { file in _ = try await file.saveTo(root) }
        func offer(_ attempt: String) -> FileCommand {
            var value = FileCommand(op: "offer", id: "legacy", attempt: attempt, name: "a.bin", size: size)
            value.multipath = true
            value.fingerprint = fp
            return value
        }
        let busy = await receiver.respond("pc", offer("busy"))
        XCTAssertEqual(busy.reason, ErrorCode.queueFull.rawValue)
        XCTAssertEqual(try Data(contentsOf: part), bytes)
        XCTAssertEqual(try Data(contentsOf: meta), expired)
        XCTAssertNotNil(owner)
        owner = nil
        let retried = await receiver.respond("pc", offer("reopen"))
        XCTAssertEqual(retried.status, "accepted")
        XCTAssertEqual(retried.completedRanges, [])
        XCTAssertFalse(FileManager.default.fileExists(atPath: part.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: meta.path))
        _ = await receiver.respond("pc", FileCommand(op: "cancel", id: "legacy", attempt: "reopen"))
    }

    func testFileSendOptionsMaxBytesPerSecValidationAndOverride() async throws {
        XCTAssertEqual(effectiveFileRateLimit(option: nil, sessionLimit: 500_000), 500_000)
        XCTAssertEqual(effectiveFileRateLimit(option: 0, sessionLimit: 500_000), 0)
        XCTAssertEqual(effectiveFileRateLimit(option: 128_000, sessionLimit: 500_000), 128_000)
        XCTAssertEqual(effectiveFileRateLimit(option: nil, sessionLimit: -10), 0)

        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("sample.bin")
        try Data([1, 2, 3, 4]).write(to: source)

        let client = ConnektClient()
        let channel = client.channel("files")
        do {
            _ = try await channel.sendFileTo("peer-a", source, options: FileSendOptions(maxBytesPerSec: -1))
            XCTFail("Negative maxBytesPerSec must throw invalidRequest")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .invalidRequest)
        }
        do {
            _ = try await channel.sendFileTo(["peer-a", "peer-b"], source, options: FileSendOptions(maxBytesPerSec: -100))
            XCTFail("Negative maxBytesPerSec must throw invalidRequest for multi-peer send")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .invalidRequest)
        }
    }
}
