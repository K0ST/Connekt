import Foundation
import XCTest
@testable import ConnektClient

final class FileMultipathResumeTests: XCTestCase {
    func testReversingPathSpeedsImmediatelyReleasesTheNewFastestWorker() throws {
        let block = 64 * 1024
        let q = MultipathFileJobQueue(missing: [(0, Int64(20 * block))], blockSize: block, startedAt: 0)
        func take(_ group: String) throws -> (Int64, Int) {
            let result = q.nextBlock(group: group, now: 0)
            let block: (Int64, Int)? = if case .block(let off, let len, _) = result { (off, len) } else { nil }
            return try XCTUnwrap(block, "No block was available before warm-up")
        }
        for _ in 0..<2 {
            for (group, delay) in [("lan", 0.1), ("usb", 0.001)] {
                let (off, len) = try take(group)
                q.markDone(offset: off, length: len, group: group, durationSec: delay)
            }
        }
        _ = try take("lan")
        let (off, len) = try take("usb")
        XCTAssertEqual(q.nextBlock(group: "lan", now: 4), .wait(seconds: 0.25))
        q.markDone(offset: off, length: len, group: "usb", durationSec: 8)
        XCTAssertEqual(q.nextBlock(group: "usb", now: 12), .wait(seconds: 0.25))
        XCTAssertFalse(q.isGroupPaused("lan"))
        guard case .block = q.nextBlock(group: "lan", now: 12) else { return XCTFail("LAN stayed paused") }
    }

    func testNewDiskCreditClearsIdleDeadlineBeforeTheNextWorkerRuns() throws {
        let q = MultipathFileJobQueue(missing: [(100, 200)], blockSize: 64 * 1024,
                                      receiverWindow: 4, resumedBytes: 100, startedAt: 0)
        for _ in 0..<4 {
            guard case .block = q.nextBlock(group: "usb", now: 0) else { return XCTFail("Expected disk credit") }
        }
        guard case .wait = q.nextBlock(group: "usb", now: 1) else { return XCTFail("Expected a full disk window") }
        q.receiverWrote(103)
        XCTAssertTrue(try q.needsReceiverProgress(now: 31, idle: 10))
        XCTAssertEqual(q.nextBlock(group: "lan", now: 31), .block(offset: 104, length: 1, takeover: false))
    }

    func testFastFingerprintDeterministicAndSensitiveToHeadMidTailSize() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ck-fp-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        var data = Data(count: 400 * 1024)
        for i in 0..<data.count {
            data[i] = UInt8((i * 31 + 7) % 251)
        }
        let url = dir.appendingPathComponent("sample.bin")
        try data.write(to: url)

        let (sz, fp1) = try fastFingerprintURL(url)
        XCTAssertEqual(sz, Int64(data.count))
        XCTAssertTrue(fp1.hasPrefix("fp1:"))
        XCTAssertEqual(fp1.count, 68)

        let direct = try fastFingerprintBytes(totalSize: Int64(data.count)) { off, len in
            data.subdata(in: Int(off)..<(Int(off) + len))
        }
        XCTAssertEqual(fp1, direct)

        // Mutating head, middle, tail, or size changes the fingerprint.
        var modMid = data
        modMid[data.count / 2] ^= 0xFF
        let fpMid = try fastFingerprintBytes(totalSize: Int64(modMid.count)) { off, len in
            modMid.subdata(in: Int(off)..<(Int(off) + len))
        }
        XCTAssertNotEqual(fp1, fpMid)

        let fpShort = try fastFingerprintBytes(totalSize: Int64(data.count - 1)) { off, len in
            data.subdata(in: Int(off)..<(Int(off) + len))
        }
        XCTAssertNotEqual(fp1, fpShort)
    }

    func testBlockHeaderRoundTripsBigEndian() {
        let hdr = encodeBlockHeader(offset: 123_456_789_012, length: 524_288)
        XCTAssertEqual(hdr.count, 12)
        let decoded = decodeBlockHeader(hdr)
        XCTAssertEqual(decoded?.0, 123_456_789_012)
        XCTAssertEqual(decoded?.1, 524_288)
    }

    func testRangeTrackerMergesSegmentsAndTracksPerPathStats() {
        let total: Int64 = 1024 * 1024
        let tracker = FileRangeTracker(totalSize: total, initialResumed: [(0, 256 * 1024)])
        XCTAssertEqual(tracker.resumedBytes, 256 * 1024)
        let missing = missingRanges(tracker.completedRanges(), totalSize: total)
        XCTAssertEqual(missing.count, 1)
        XCTAssertEqual(missing[0].0, 256 * 1024)
        XCTAssertEqual(missing[0].1, total)

        tracker.markActive(start: 512 * 1024, end: 768 * 1024, transport: "lan")
        tracker.markDone(start: 256 * 1024, end: 512 * 1024, transport: "usb", now: 10.0)
        XCTAssertEqual(tracker.markDone(start: 256 * 1024, end: 512 * 1024, transport: "lan", now: 10.1), 0)

        let segs = tracker.mergedSegments()
        XCTAssertEqual(segs.count, 3)
        XCTAssertEqual(segs[0].state, .resumed)
        XCTAssertEqual(segs[1].state, .done)
        XCTAssertEqual(segs[1].transport, "usb")
        XCTAssertEqual(segs[2].state, .active)
        XCTAssertEqual(segs[2].transport, "lan")

        let stats = tracker.byPathStats(now: 10.5)
        XCTAssertEqual(stats["usb"]?.bytes, 256 * 1024)
    }

    func testJobQueueSupportsTailTakeoverAndReturnInflight() {
        let queue = MultipathFileJobQueue(missing: [(0, 512 * 1024)], blockSize: 256 * 1024, startedAt: 100.0)
        let j1 = queue.nextBlock(group: "usb", now: 100.0, activeGroupCount: 2)
        let j2 = queue.nextBlock(group: "lan", now: 100.0, activeGroupCount: 2)
        XCTAssertEqual(j1, .block(offset: 0, length: 256 * 1024, takeover: false))
        XCTAssertEqual(j2, .block(offset: 256 * 1024, length: 256 * 1024, takeover: false))

        // Pending is empty, but lan's block is still in-flight before takeover threshold: must wait, not done.
        if case .wait(let waitSec) = queue.nextBlock(group: "usb", now: 100.01, activeGroupCount: 2) {
            XCTAssertGreaterThan(waitSec, 0.0)
        } else {
            XCTFail("Expected .wait before tail takeover threshold")
        }

        queue.markDone(offset: 0, length: 256 * 1024, group: "usb", durationSec: 0.02)
        // Still before threshold (0.4s): must wait.
        if case .wait = queue.nextBlock(group: "usb", now: 100.2, activeGroupCount: 2) {
        } else {
            XCTFail("Expected .wait while waiting for tail takeover")
        }

        // Past threshold: usb takes over lan's straggler block.
        let takeover = queue.nextBlock(group: "usb", now: 100.5, activeGroupCount: 2)
        XCTAssertEqual(takeover, .block(offset: 256 * 1024, length: 256 * 1024, takeover: true))

        // While taken-over block is still in-flight, queue is not finished -> wait, not done.
        if case .wait = queue.nextBlock(group: "usb", now: 100.51, activeGroupCount: 2) {
        } else {
            XCTFail("Expected .wait while inflight block has not finished")
        }

        queue.markDone(offset: 256 * 1024, length: 256 * 1024, group: "usb", durationSec: 0.02)
        XCTAssertTrue(queue.isFinished)
        XCTAssertEqual(queue.nextBlock(group: "usb", now: 100.55, activeGroupCount: 2), .done)

        let q2 = MultipathFileJobQueue(missing: [(0, 256 * 1024)], blockSize: 256 * 1024, startedAt: 100.0)
        XCTAssertEqual(
            q2.nextBlock(group: "usb", now: 100.0, activeGroupCount: 2),
            .block(offset: 0, length: 256 * 1024, takeover: false)
        )
        q2.returnInflight(group: "usb")
        XCTAssertEqual(
            q2.nextBlock(group: "lan", now: 100.01, activeGroupCount: 1),
            .block(offset: 0, length: 256 * 1024, takeover: false)
        )
    }

    func testJobQueueGainProtectionWaitsAndAutoUnpausesWhenSolo() {
        let blockSize = 256 * 1024
        let queue = MultipathFileJobQueue(
            missing: [(0, Int64(blockSize * 8))],
            blockSize: blockSize,
            startedAt: 100.0
        )

        // Complete 2 fast blocks on usb (~50 MB/s) and 2 very slow blocks on lan (~1 MB/s, >10x slower).
        for i in 0..<2 {
            let b = queue.nextBlock(group: "usb", now: 100.0 + Double(i) * 0.01, activeGroupCount: 2)
            guard case .block(let off, let len, false) = b else {
                XCTFail("Expected usb block")
                return
            }
            queue.markDone(offset: off, length: len, group: "usb", durationSec: 0.005)
        }
        for i in 0..<2 {
            let b = queue.nextBlock(group: "lan", now: 100.5 + Double(i) * 0.3, activeGroupCount: 2)
            guard case .block(let off, let len, false) = b else {
                XCTFail("Expected lan block")
                return
            }
            queue.markDone(offset: off, length: len, group: "lan", durationSec: 0.25)
        }

        // Keep usb active on one inflight block after gain warmup (>= 3s).
        let usbActive = queue.nextBlock(group: "usb", now: 104.0, activeGroupCount: 2)
        guard case .block = usbActive else {
            XCTFail("Expected active usb block")
            return
        }

        // With 2 active groups, lan hits gain protection -> .wait (NOT .done) and is recorded paused.
        if case .wait(let sec) = queue.nextBlock(group: "lan", now: 104.1, activeGroupCount: 2) {
            XCTAssertGreaterThan(sec, 0.0)
        } else {
            XCTFail("Expected .wait for slow group under gain protection")
        }
        XCTAssertTrue(queue.isGroupPaused("lan"))

        // When activeGroupCount drops to 1, pausedGroups auto-clears and lan resumes pulling blocks.
        let resumed = queue.nextBlock(group: "lan", now: 104.2, activeGroupCount: 1)
        if case .block(_, let len, false) = resumed {
            XCTAssertEqual(len, blockSize)
        } else {
            XCTFail("Expected lan to auto-unpause and receive next block when activeGroupCount <= 1")
        }
        XCTAssertFalse(queue.isGroupPaused("lan"))
    }

    func testResumeCheckpointStoreSaveLoadAndCleanup() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ck-cp-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fp = "fp1:" + String(repeating: "a", count: 64)
        let total: Int64 = 1024 * 1024
        let (partURL, metaURL) = ResumeCheckpointStore.checkpointURLs(
            directory: dir, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        try Data(count: 512 * 1024).write(to: partURL)
        ResumeCheckpointStore.save(
            metaURL: metaURL, src: "pc", channel: "drop", fingerprint: fp, totalSize: total, ranges: [(0, 512 * 1024)]
        )

        let managed = try ResumeCheckpointStore.managedDirectory(in: dir)
        let key = ResumeCheckpointStore.keyHash(src: "pc", channel: "drop", name: "", fingerprint: fp, totalSize: total)
        var lease: ResumeCheckpointLease? = try ResumeCheckpointLease(directory: managed, key: key)
        let loaded = ResumeCheckpointStore.load(
            directory: dir, lease: try XCTUnwrap(lease), src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        XCTAssertNotNil(loaded)
        XCTAssertEqual(loaded?.ranges.count, 1)
        XCTAssertEqual(loaded?.ranges[0].1, 512 * 1024)

        lease = nil
        ResumeCheckpointStore.cleanupExpired(directory: dir, lockDirectory: managed, maxAgeMs: -1)
        XCTAssertFalse(FileManager.default.fileExists(atPath: partURL.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: metaURL.path))
    }

    func testResumeCheckpointRejectsAndDeletesOversizedPartFile() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ck-oversized-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fp = "fp1:" + String(repeating: "d", count: 64)
        let total: Int64 = 512 * 1024
        let managed = try ResumeCheckpointStore.managedDirectory(in: dir)
        let key = ResumeCheckpointStore.keyHash(src: "pc", channel: "drop", name: "", fingerprint: fp, totalSize: total)
        let lease = try ResumeCheckpointLease(directory: managed, key: key)
        let (partURL, metaURL) = ResumeCheckpointStore.checkpointURLs(
            directory: dir, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        try Data(count: Int(total) + 1024).write(to: partURL)
        ResumeCheckpointStore.save(
            metaURL: metaURL, src: "pc", channel: "drop", fingerprint: fp, totalSize: total, ranges: [(0, 256 * 1024)]
        )
        XCTAssertTrue(FileManager.default.fileExists(atPath: partURL.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: metaURL.path))

        let loaded = ResumeCheckpointStore.load(
            directory: dir, lease: lease, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        XCTAssertNil(loaded)
        XCTAssertFalse(FileManager.default.fileExists(atPath: partURL.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: metaURL.path))
    }

    func testResumeCheckpointAcceptsMissingVersionAndRejectsUnknownVersion() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ck-ver-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fp = "fp1:" + String(repeating: "e", count: 64)
        let total: Int64 = 1024 * 1024
        let managed = try ResumeCheckpointStore.managedDirectory(in: dir)
        let key = ResumeCheckpointStore.keyHash(src: "pc", channel: "drop", name: "", fingerprint: fp, totalSize: total)
        let lease = try ResumeCheckpointLease(directory: managed, key: key)
        let (partURL, metaURL) = ResumeCheckpointStore.checkpointURLs(
            directory: dir, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        try Data(count: 512 * 1024).write(to: partURL)

        // Save writes version=1.
        ResumeCheckpointStore.save(
            metaURL: metaURL, src: "pc", channel: "drop", fingerprint: fp, totalSize: total, ranges: [(0, 512 * 1024)]
        )
        let savedData = try Data(contentsOf: metaURL)
        var obj = try XCTUnwrap(JSONSerialization.jsonObject(with: savedData) as? [String: Any])
        XCTAssertEqual(obj["version"] as? Int, 1)

        // Missing "version" loads cleanly for backward/forward interop.
        obj.removeValue(forKey: "version")
        try JSONSerialization.data(withJSONObject: obj).write(to: metaURL)
        let loadedMissingVersion = ResumeCheckpointStore.load(
            directory: dir, lease: lease, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        XCTAssertNotNil(loadedMissingVersion)
        XCTAssertEqual(loadedMissingVersion?.ranges.count, 1)
        XCTAssertEqual(loadedMissingVersion?.ranges[0].0, 0)
        XCTAssertEqual(loadedMissingVersion?.ranges[0].1, 512 * 1024)

        // Unknown version=99 must be rejected.
        obj["version"] = 99
        try JSONSerialization.data(withJSONObject: obj).write(to: metaURL)
        let loadedFutureVersion = ResumeCheckpointStore.load(
            directory: dir, lease: lease, src: "pc", channel: "drop", fingerprint: fp, totalSize: total
        )
        XCTAssertNil(loadedFutureVersion)
    }

    func testFileRangeTrackerCoalescesContiguousAndOutOfOrderChunks() {
        let chunkSize: Int64 = 64 * 1024
        let count = 1_000
        let total = chunkSize * Int64(count)
        let tracker = FileRangeTracker(totalSize: total)
        for i in 0..<count {
            let start = Int64(i) * chunkSize
            tracker.markDone(start: start, end: start + chunkSize, transport: "usb", now: 10.0 + Double(i) * 0.001)
        }
        XCTAssertEqual(tracker.totalCompletedBytes(), total)
        XCTAssertEqual(tracker.doneIntervalCount, 1)
        let segs = tracker.mergedSegments()
        XCTAssertEqual(segs.count, 1)
        XCTAssertEqual(segs[0].start, 0)
        XCTAssertEqual(segs[0].end, total)
        XCTAssertEqual(segs[0].transport, "usb")

        // Out-of-order gap fill also coalesces back down to 1 interval.
        let ooo = FileRangeTracker(totalSize: 3 * chunkSize)
        ooo.markDone(start: 2 * chunkSize, end: 3 * chunkSize, transport: "lan", now: 20.0)
        ooo.markDone(start: 0, end: chunkSize, transport: "lan", now: 20.1)
        XCTAssertEqual(ooo.doneIntervalCount, 2)
        ooo.markDone(start: chunkSize, end: 2 * chunkSize, transport: "lan", now: 20.2)
        XCTAssertEqual(ooo.doneIntervalCount, 1)
        XCTAssertEqual(ooo.mergedSegments().count, 1)
    }

    func testSha256FdMatchesSha256FileURLAcrossMultiBufferSize() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ck-sha-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let size = 600 * 1024 + 137
        var data = Data(count: size)
        for i in 0..<size {
            data[i] = UInt8((i &* 17 &+ 5) % 251)
        }
        let fileURL = dir.appendingPathComponent("blob.bin")
        try data.write(to: fileURL)

        let (urlLen, urlHash) = try sha256FileURL(fileURL)
        let fd = open(fileURL.path, O_RDONLY | O_CLOEXEC)
        XCTAssertGreaterThanOrEqual(fd, 0)
        defer { close(fd) }
        let (fdLen, fdHash) = try sha256Fd(fd)

        XCTAssertEqual(urlLen, Int64(size))
        XCTAssertEqual(fdLen, urlLen)
        XCTAssertEqual(fdHash, urlHash)
    }
}

#if os(macOS)
extension IntegrationTests {
    func testMultipathFileTransferThroughRealRustHub() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ck-mp-e2e-\(UUID().uuidString)")
        let inbox = root.appendingPathComponent("inbox")
        try FileManager.default.createDirectory(at: inbox, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        // 4 MiB file (>= multipathMinFileBytes) exercises file_multipath_v1 end-to-end through Rust Hub.
        let size = 4 * 1024 * 1024
        var bytes = Data(count: size)
        bytes.withUnsafeMutableBytes { raw in
            guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
            for i in 0..<size {
                ptr[i] = UInt8((i &* 31 &+ 17) % 251)
            }
        }
        let source = root.appendingPathComponent("payload_4m.bin")
        try bytes.write(to: source)

        var cfg = ConnektConfig()
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.lan = LanConfig(url: try launchHub())
        let sender = ConnektClient(config: cfg)
        let receiver = ConnektClient(config: cfg)
        let sub = receiver.channel("mp_drop").onFile { file in
            try await file.saveTo(inbox)
        }
        sender.start()
        receiver.start()
        defer {
            sub.cancel()
            sender.stop()
            receiver.stop()
        }
        try await waitUntil(timeoutSec: 5) { sender.peers.count == 2 && receiver.peers.count == 2 }

        final class ProgressFlags: @unchecked Sendable {
            let lock = NSLock()
            var sawSegments = false
            var sawPathStats = false
            func record(_ p: FileProgress) {
                lock.withLock {
                    if !p.segments.isEmpty { sawSegments = true }
                    if !p.byPath.isEmpty { sawPathStats = true }
                }
            }
            func snapshot() -> (Bool, Bool) {
                lock.withLock { (sawSegments, sawPathStats) }
            }
        }
        let flags = ProgressFlags()
        let receipt = try await sender.channel("mp_drop").sendFileTo(
            receiver.peerId,
            source,
            options: FileSendOptions(onProgress: { p in
                flags.record(p)
            })
        )
        XCTAssertEqual(receipt.size, Int64(size))
        let saved = inbox.appendingPathComponent(receipt.name)
        XCTAssertEqual(try Data(contentsOf: saved), bytes)
        let (hasSegs, hasPaths) = flags.snapshot()
        XCTAssertTrue(hasSegs, "Expected segmented progress on 4 MiB multipath transfer")
        XCTAssertTrue(hasPaths, "Expected per-path progress stats on 4 MiB multipath transfer")
    }
}
#endif

extension FileMultipathResumeTests {
    func testCleanupPreservesUnrelatedAndMalformedFilesAndDirectories() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let names = [".connekt-resume-client", ".connekt-resume-" + String(repeating: "a", count: 24)]
        for name in names {
            try Data([2]).write(to: root.appendingPathComponent(name + ".ckresume.json"))
            try Data([3]).write(to: root.appendingPathComponent(name + ".part"))
        }
        let control = root.appendingPathComponent("control")
        try FileManager.default.createDirectory(at: control, withIntermediateDirectories: true)
        let lockDirectory = try ResumeCheckpointStore.managedDirectory(in: control)
        let unknown = root.appendingPathComponent(".connekt-ios-resume-v1")
        try FileManager.default.createDirectory(at: unknown, withIntermediateDirectories: false)
        XCTAssertThrowsError(try ResumeCheckpointStore.managedDirectory(in: root))
        ResumeCheckpointStore.cleanupExpired(directory: root, lockDirectory: lockDirectory, maxAgeMs: -1)
        for name in names {
            XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent(name + ".ckresume.json")), Data([2]))
            XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent(name + ".part")), Data([3]))
        }
    }
}
