import Foundation

/// Thread-safe multi-link session engine powering `ConnektClient`.
///
/// Encapsulates USB loopback (`usbmuxd`), LAN WebSocket, Bonjour discovery, hot-standby failover,
/// `HELLO`/`HELLO_ACK` handshakes, heartbeats, DATA routing, RPC timeouts, and 0-RTT streams.
internal final class SessionManager: @unchecked Sendable {
    let peerId: String
    private let deviceId: String

    private let lock = NSLock()
    private var config: ConnektConfig
    private var store: EndpointIdentityStore
    private let ephemeralIdentity: Bool

    private var started = false
    private var currentState: ConnectionState = .disconnected
    private var currentPeers: [PeerInfo] = []

    private var nextLinkIdSeq: UInt64 = 1
    private var nextListenerId: UInt64 = 1
    private var nextReqId: UInt32 = 1
    private var nextStreamId: UInt32 = 1

    private struct PendingHandshake {
        let sessionId: String
        let epoch: UInt64
        let startedAfterConnect: Bool
    }

    private var pendingLinks: [UInt64: FrameLink] = [:]
    private var pendingHandshakes: [UInt64: PendingHandshake] = [:]
    private var authenticatedLinks: [TransportKind: FrameLink] = [:]
    // A link waits for HELLO_ACK first, then checks read activity and sends heartbeats.
    private var linkTasks: [UInt64: Task<Void, Never>] = [:]
    private var lastRead: [UInt64: UInt64] = [:]

    internal let reliableSession: ReliableSession
    private let inboundDispatchLock = NSLock()
    private var currentSessionId: String = ""
    private var currentHubId: String? = nil
    private var reliableMode = false
    private var hasConnectedOnce = false
    private var observedInitialSessionStart = false
    private var inGraceWindow = false
    private var graceTask: Task<Void, Never>?
    private var watchdogTask: Task<Void, Never>?

    private var usbServer: UsbLoopbackServer?
    private var bonjourBrowser: BonjourHubBrowser?
    private var lanLoopTask: Task<Void, Never>?
    private var lanEnabledRuntime = false
    private var manualLanConnection = false
    private var explicitLanUrl: String?
    private var discoveredLanUrls: [String] = []
    private let urlSession: URLSession
    private var scheduler: OutboundScheduler!

    private final class PendingRequestBox: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<Payload, Error>?
        private var resolved = false
        private var timeoutTask: Task<Void, Never>?
        private var sendTask: Task<Void, Never>?

        init(_ continuation: CheckedContinuation<Payload, Error>) {
            self.continuation = continuation
        }

        var isResolved: Bool {
            lock.withLock { resolved }
        }

        func attach(timeoutTask: Task<Void, Never>, sendTask: Task<Void, Never>) {
            var cancelBoth = false
            lock.lock()
            if resolved {
                cancelBoth = true
            } else {
                self.timeoutTask = timeoutTask
                self.sendTask = sendTask
            }
            lock.unlock()
            if cancelBoth {
                timeoutTask.cancel()
                sendTask.cancel()
            }
        }

        func resume(with result: Result<Payload, Error>) {
            let cont: CheckedContinuation<Payload, Error>?
            let timer: Task<Void, Never>?
            let sender: Task<Void, Never>?
            lock.lock()
            resolved = true
            cont = continuation
            continuation = nil
            timer = timeoutTask
            timeoutTask = nil
            sender = sendTask
            sendTask = nil
            lock.unlock()
            timer?.cancel()
            sender?.cancel()
            cont?.resume(with: result)
        }
    }

    private var pendingRequests: [UInt32: PendingRequestBox] = [:]
    private var incomingRequests: [UInt64: Task<Void, Never>] = [:]
    private var outboundStreams: [UInt32: OutboundStream] = [:]
    private var inboundStreams: [UInt32: InboundStream] = [:]

    private var messageListeners: [String: [UInt64: @Sendable (IncomingMessage) -> Void]] = [:]
    private var anyMessageListeners: [UInt64: @Sendable (IncomingMessage) -> Void] = [:]
    private var requestHandlers: [String: (UInt64, @Sendable (IncomingRequest) async throws -> Payload)] = [:]
    private var streamHandlers: [String: (UInt64, @Sendable (InboundStream) async -> Void)] = [:]
    private var stateStreams: [UInt64: AsyncStream<ConnectionState>.Continuation] = [:]
    private var peerStreams: [UInt64: AsyncStream<[PeerInfo]>.Continuation] = [:]
    private var stateListeners: [UInt64: @Sendable (ConnectionState) -> Void] = [:]
    private var peersListeners: [UInt64: @Sendable ([PeerInfo]) -> Void] = [:]

    init(config: ConnektConfig, ephemeralIdentity: Bool = false, peerId: String? = nil) {
        self.config = config
        self.ephemeralIdentity = ephemeralIdentity
        self.store = EndpointIdentityStore(
            persistUrls: config.rememberLastLanUrl && !ephemeralIdentity,
            appId: config.appId
        )
        if ephemeralIdentity {
            let rand = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()
            self.peerId = "ios:\(rand)"
            self.deviceId = String(rand)
        } else {
            self.peerId = peerId ?? store.loadOrCreatePeerId()
            self.deviceId = store.loadOrCreateDeviceId()
        }
        let sessionCfg = URLSessionConfiguration.ephemeral
        sessionCfg.timeoutIntervalForRequest = 10
        self.urlSession = URLSession(configuration: sessionCfg)
        self.reliableSession = ReliableSession(maxReplayBytes: config.replayMaxBytes)
        self.scheduler = OutboundScheduler(
            selectLink: { [weak self] in
                self?.selectActiveLink()
            },
            selectLinkForEpoch: { [weak self] expectedEpoch in
                self?.selectActiveLink(matchingEpoch: expectedEpoch)
            },
            stampAndSelectLink: { [weak self] frame, expectedEpoch in
                self?.stampAndSelectActiveLink(frame: frame, expectedEpoch: expectedEpoch)
                    ?? .offline("ConnektClient released")
            },
            reliableSession: self.reliableSession,
            isReliableMode: { [weak self] in
                self?.isReliableModeActive() ?? false
            },
            isInGraceWindow: { [weak self] in
                self?.isGraceWindowActive() ?? false
            },
            onLinkWriteFailed: { [weak self] failedLink, _ in
                self?.handleLinkClosed(failedLink)
            }
        )
    }

    deinit {
        stop()
        for stream in stateStreams.values { stream.finish() }
        for stream in peerStreams.values { stream.finish() }
        urlSession.invalidateAndCancel()
    }

    // MARK: - Public State & Diagnostics

    var isConnected: Bool {
        if case .connected = state { return true }
        return false
    }

    var state: ConnectionState {
        lock.lock()
        defer { lock.unlock() }
        return currentState
    }

    var peers: [PeerInfo] {
        lock.lock()
        defer { lock.unlock() }
        return currentPeers
    }

    /// Returns the currently bound local USB loopback TCP port (useful for diagnostics & tests).
    var boundUsbPort: UInt16? {
        lock.lock()
        let srv = usbServer
        lock.unlock()
        return srv?.boundPort
    }

    func updateConfig(_ newConfig: ConnektConfig) {
        // Never apply a different product's config to an authenticated session.
        if lock.withLock({ started && !appIdsMatch(config.appId, newConfig.appId) }) {
            stop()
        }
        lock.lock()
        if !appIdsMatch(config.appId, newConfig.appId) || config.rememberLastLanUrl != newConfig.rememberLastLanUrl {
            store = EndpointIdentityStore(
                persistUrls: newConfig.rememberLastLanUrl && !ephemeralIdentity,
                appId: newConfig.appId
            )
            discoveredLanUrls.removeAll()
            explicitLanUrl = nil
        }
        config = newConfig
        lock.unlock()
        reliableSession.updateMaxReplayBytes(newConfig.replayMaxBytes)
    }

    internal var currentSessionIdSnapshot: String {
        lock.withLock { currentSessionId }
    }

    internal var currentHubIdSnapshot: String? {
        lock.withLock { currentHubId }
    }

    internal var activeLinkIdSnapshot: UInt64? {
        selectActiveLink()?.linkId
    }

    internal var isInGraceWindowSnapshot: Bool {
        lock.withLock { inGraceWindow }
    }

    internal var isLanLoopRunning: Bool {
        lock.withLock { lanLoopTask != nil }
    }

    internal var pendingHighQueueCountSnapshot: Int {
        scheduler.currentHighQueueCount
    }

    private static func generateSessionId() -> String {
        String(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16)).lowercased()
    }

    // MARK: - Lifecycle

    func start() {
        let cfg: ConnektConfig
        lock.lock()
        if started {
            lock.unlock()
            return
        }
        started = true
        cfg = config
        currentSessionId = Self.generateSessionId()
        currentHubId = nil
        reliableMode = false
        hasConnectedOnce = false
        observedInitialSessionStart = false
        inGraceWindow = false
        pendingHandshakes.removeAll()
        graceTask?.cancel()
        graceTask = nil
        watchdogTask?.cancel()
        watchdogTask = nil
        reliableSession.reset()
        lanEnabledRuntime = cfg.enableLan || cfg.lanServerUrl != nil
        manualLanConnection = false
        explicitLanUrl = nil
        scheduler.start()
        let startingSession = currentSessionId
        lock.unlock()

        recomputeConnectionState()

        if cfg.enableUsb {
            let srv = UsbLoopbackServer(
                portRange: cfg.usbPortRange,
                nextLinkId: { [weak self] in self?.allocLinkId() ?? 0 },
                onAccept: { [weak self] link in self?.handleLinkOpened(link) },
                onFrame: { [weak self] link, frame in self?.handleFrame(link, frame) },
                onClosed: { [weak self] link in self?.handleLinkClosed(link) }
            )
            lock.lock()
            // A state listener can synchronously stop (and restart) this client.
            guard started, currentSessionId == startingSession else {
                lock.unlock()
                return
            }
            usbServer = srv
            srv.start()
            lock.unlock()
        }

        if cfg.enableLan || cfg.lanServerUrl != nil {
            if cfg.enableLanDiscovery && cfg.lanServerUrl == nil {
                startBonjourBrowser(appId: cfg.appId, session: startingSession)
            }
            let startLanNow = cfg.lanAutoSwitch == .hotStandby
                || (cfg.lanAutoSwitch == .onUsbDisconnect && !cfg.enableUsb)
            if startLanNow {
                startLanReconnectLoop()
            }
        }
    }

    func stop() {
        let oldUsb: UsbLoopbackServer?
        let oldBonjour: BonjourHubBrowser?
        let oldLanTask: Task<Void, Never>?
        let oldGraceTask: Task<Void, Never>?
        let oldWatchdogTask: Task<Void, Never>?
        let linksToClose: [FrameLink]
        let hbTasks: [Task<Void, Never>]

        lock.lock()
        guard started else {
            lock.unlock()
            return
        }
        started = false
        currentHubId = nil
        reliableMode = false
        hasConnectedOnce = false
        observedInitialSessionStart = false
        inGraceWindow = false
        oldGraceTask = graceTask
        graceTask = nil
        oldWatchdogTask = watchdogTask
        watchdogTask = nil
        lanEnabledRuntime = false
        oldUsb = usbServer
        usbServer = nil
        oldBonjour = bonjourBrowser
        bonjourBrowser = nil
        discoveredLanUrls.removeAll()
        oldLanTask = lanLoopTask
        lanLoopTask = nil
        linksToClose = Array(pendingLinks.values) + Array(authenticatedLinks.values)
        pendingLinks.removeAll()
        pendingHandshakes.removeAll()
        authenticatedLinks.removeAll()
        hbTasks = Array(linkTasks.values)
        linkTasks.removeAll()
        lastRead.removeAll()
        reliableSession.reset()
        // Remove only this session's work before allowing a concurrent restart.
        let reason = "ConnektClient stopped"
        let failRequests = detachInFlightOperationsLocked(reason: reason)
        let failQueued = scheduler.detachPendingEntriesForFailure(reason: reason, stopping: true)
        lock.unlock()

        oldWatchdogTask?.cancel()
        oldGraceTask?.cancel()
        oldUsb?.stop()
        oldBonjour?.stop()
        oldLanTask?.cancel()
        for t in hbTasks { t.cancel() }
        failQueued()
        for link in linksToClose { link.close() }

        failRequests()
        recomputeConnectionState()
    }

    // MARK: - TransportController Runtime Escape Hatch

    func connectLan(_ url: String) {
        let trimmed = url.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("ws://") || trimmed.hasPrefix("wss://") else { return }

        let oldPendingLinks: [FrameLink]
        let replacingLan: Bool
        let oldTask: Task<Void, Never>?
        let isStarted: Bool
        lock.lock()
        explicitLanUrl = trimmed
        lanEnabledRuntime = true
        manualLanConnection = true
        // Keep a healthy link until the candidate has proved it belongs to this app.
        oldPendingLinks = pendingLinks.values.filter { $0.kind == .lan }
        replacingLan = authenticatedLinks[.lan]?.isOpen == true
        oldTask = lanLoopTask
        lanLoopTask = nil
        isStarted = started
        lock.unlock()

        oldTask?.cancel()
        for link in oldPendingLinks { handleLinkClosed(link) }
        if isStarted {
            startLanReconnectLoop(replacingWith: replacingLan ? trimmed : nil)
        }
    }

    func disconnectLan() {
        let oldLanLinks: [FrameLink]
        let oldTask: Task<Void, Never>?
        let oldBonjour: BonjourHubBrowser?
        lock.lock()
        lanEnabledRuntime = false
        explicitLanUrl = nil
        manualLanConnection = false
        oldLanLinks = lanLinksLocked()
        oldTask = lanLoopTask
        lanLoopTask = nil
        oldBonjour = bonjourBrowser
        bonjourBrowser = nil
        lock.unlock()

        oldTask?.cancel()
        oldBonjour?.stop()
        for link in oldLanLinks { handleLinkClosed(link) }
        recomputeConnectionState()
    }

    private func lanLinksLocked() -> [FrameLink] {
        var links = pendingLinks.values.filter { $0.kind == .lan }
        if let active = authenticatedLinks[.lan] { links.append(active) }
        return links
    }

    func cachedLanUrls() -> [String] {
        lock.withLock { store }.loadLanUrls()
    }

    func clearLanCache() {
        lock.withLock { store }.clearLanUrls()
    }

    // MARK: - Messaging, RPC & Streaming

    func post(channel: String, data: Data, to: String) -> Bool {
        guard let epoch = activeSessionEpoch() else { return false }
        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        guard let frame = try? Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data) else {
            return false
        }
        return scheduler.enqueueBestEffort(frame, expectedEpoch: epoch)
    }

    func postMany(channel: String, data: Data, to targets: [String]) -> Bool {
        guard !targets.isEmpty, let epoch = activeSessionEpoch() else { return false }
        let hdr = RouteHeader(src: peerId, dst: "", dsts: targets, ch: channel)
        guard let frame = try? Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data) else {
            return false
        }
        return scheduler.enqueueBestEffort(frame, expectedEpoch: epoch)
    }

    func send(channel: String, data: Data, to: String) async throws {
        guard let epoch = activeSessionEpoch() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        let frame = try Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data)
        try await scheduler.enqueueReliable(frame, expectedEpoch: epoch)
    }

    func sendMany(channel: String, data: Data, to targets: [String]) async throws {
        guard !targets.isEmpty else { return }
        guard let epoch = activeSessionEpoch() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let hdr = RouteHeader(src: peerId, dst: "", dsts: targets, ch: channel)
        let frame = try Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data)
        try await scheduler.enqueueReliable(frame, expectedEpoch: epoch)
    }

    func request(channel: String, data: Data, to: String, timeoutMs: Int?) async throws -> Payload {
        guard let epoch = activeSessionEpoch() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let (effectiveTimeoutMs, reqId): (Int, UInt32) = lock.withLock {
            (timeoutMs ?? config.defaultRequestTimeoutMs, allocReqIdLocked())
        }

        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        let frame = try Frame.withJsonHeader(type: .req, headerObj: hdr, payload: data, reqId: reqId)

        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Payload, Error>) in
                let box = PendingRequestBox(cont)
                // Cancellation removes the same entry under this lock. Never leave a
                // gap where cancellation can miss registration and the RPC still runs.
                lock.lock()
                guard !Task.isCancelled, started, scheduler.currentSessionEpoch == epoch else {
                    lock.unlock()
                    if Task.isCancelled {
                        cont.resume(throwing: CancellationError())
                    } else {
                        cont.resume(throwing: ConnektError(.peerOffline, "Hub session changed"))
                    }
                    return
                }
                pendingRequests[reqId] = box
                lock.unlock()

                let nsTimeout = Self.nanoseconds(effectiveTimeoutMs)
                let timerTask = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: nsTimeout)
                    guard !Task.isCancelled, let self else { return }
                    let expired = self.lock.withLock { self.pendingRequests.removeValue(forKey: reqId) }
                    expired?.resume(with: .failure(ConnektError(.timeout, "Request timed out after \(effectiveTimeoutMs)ms")))
                }

                let sendTask = Task { [weak self] in
                    guard let self else { return }
                    do {
                        try await self.scheduler.enqueueReliable(frame, expectedEpoch: epoch, shouldSend: { !box.isResolved })
                    } catch is CancellationError {
                        return
                    } catch {
                        let removed = self.lock.withLock { self.pendingRequests.removeValue(forKey: reqId) }
                        removed?.resume(with: .failure(error))
                    }
                }
                box.attach(timeoutTask: timerTask, sendTask: sendTask)
            }
        } onCancel: { [weak self] in
            guard let self else { return }
            let cancelled = self.lock.withLock { self.pendingRequests.removeValue(forKey: reqId) }
            cancelled?.resume(with: .failure(CancellationError()))
        }
    }

    func openStream(channel: String, to: String, meta: [String: String]) async throws -> OutboundStream {
        try await openStreamInternal(channel: channel, dst: to, dsts: nil, meta: meta)
    }

    func openStreamMany(channel: String, to targets: [String], meta: [String: String]) async throws -> OutboundStream {
        try await openStreamInternal(channel: channel, dst: "", dsts: targets, meta: meta)
    }

    private func openStreamInternal(
        channel: String,
        dst: String,
        dsts: [String]?,
        meta: [String: String]
    ) async throws -> OutboundStream {
        guard let epoch = activeSessionEpoch() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let streamId: UInt32 = lock.withLock { allocStreamIdLocked() }

        // Pre-build and validate STREAM_OPEN (header <= 65535 bytes) before registering stream state.
        let hdr = RouteHeader(
            src: peerId,
            dst: dst,
            dsts: (dsts?.isEmpty == false) ? dsts : nil,
            ch: channel,
            meta: meta.isEmpty ? nil : meta
        )
        let openFrame = try Frame.withJsonHeader(type: .streamOpen, headerObj: hdr, streamId: streamId)

        let stream = OutboundStream(
            streamId: streamId,
            channel: channel,
            writeChunkFn: { [weak self] sid, chunk in
                guard let self else {
                    throw ConnektError(.peerOffline, "ConnektClient released")
                }
                guard self.activeSessionEpoch() == epoch else {
                    throw ConnektError(.peerOffline, "ConnektClient is not connected")
                }
                let f = Frame(type: .streamChunk, streamId: sid, payload: chunk)
                try await self.scheduler.enqueueReliable(f, forceBulk: true, expectedEpoch: epoch)
            },
            tryWriteChunksFn: { [weak self] sid, chunks in
                guard let self else { return false }
                let frames = chunks.map { Frame(type: .streamChunk, streamId: sid, payload: $0) }
                return self.lock.withLock {
                    guard self.outboundStreams[sid] != nil, self.hasActiveOrGraceSessionLocked else { return false }
                    return self.scheduler.enqueueBestEffortBatch(frames, forceBulk: true, expectedEpoch: epoch)
                }
            },
            closeFn: { [weak self] sid, errCode, reason in
                self?.closeOutboundStream(streamId: sid, channel: channel, epoch: epoch, errCode: errCode, reason: reason)
            }
        )

        guard withSession(epoch, {
            outboundStreams[streamId] = stream
            return true
        }) == true else { throw ConnektError(.peerOffline, "Hub session changed") }
        do {
            try await scheduler.enqueueReliable(openFrame, forceBulk: true, expectedEpoch: epoch)
            return stream
        } catch {
            lock.withLock { _ = outboundStreams.removeValue(forKey: streamId) }
            throw error
        }
    }

    private func closeOutboundStream(streamId: UInt32, channel: String, epoch: UInt64, errCode: ErrorCode?, reason: String?) {
        guard withSession(epoch, { outboundStreams.removeValue(forKey: streamId) }) != nil else { return }
        let frame: Frame
        if let errCode {
            let hdr = RouteHeader(src: peerId, dst: "", ch: channel, errCode: errCode.rawValue, errMsg: reason ?? errCode.rawValue)
            frame = Frame.errorReply(type: .streamClose, header: hdr, streamId: streamId)
        } else {
            frame = Frame(type: .streamClose, streamId: streamId)
        }
        enqueueStreamClose(frame, epoch: epoch, upstream: false)
    }

    private func terminateInboundStream(streamId: UInt32, channel: String, epoch: UInt64, code: ErrorCode, reason: String) {
        guard withSession(epoch, {
            inboundStreams.removeValue(forKey: streamId)
            return true
        }) == true else { return }
        let hdr = RouteHeader(src: peerId, dst: "", ch: channel, errCode: code.rawValue, errMsg: reason)
        let frame = Frame.errorReply(type: .streamClose, header: hdr, streamId: streamId)
        enqueueStreamClose(frame, epoch: epoch, upstream: true)
    }

    private func enqueueStreamClose(_ frame: Frame, epoch: UInt64, upstream: Bool) {
        // Sender EOF follows all queued chunks. Receiver cancellation can go first.
        if !scheduler.enqueueBestEffort(frame, forceHigh: upstream, expectedEpoch: epoch) {
            Task { [weak self] in
                try? await self?.scheduler.enqueueReliable(frame, forceHigh: upstream, expectedEpoch: epoch)
            }
        }
    }

    // MARK: - Subscriptions (safe before or after start)

    func onMessage(channel: String, listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        var map = messageListeners[channel] ?? [:]
        map[id] = listener
        messageListeners[channel] = map
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.messageListeners[channel]?.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    func onAnyMessage(listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        anyMessageListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.anyMessageListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    func onRequest(channel: String, handler: @escaping @Sendable (IncomingRequest) async throws -> Payload) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        requestHandlers[channel] = (id, handler)
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            if self.requestHandlers[channel]?.0 == id {
                self.requestHandlers.removeValue(forKey: channel)
            }
            self.lock.unlock()
        }
    }

    func onStream(channel: String, handler: @escaping @Sendable (InboundStream) async -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        streamHandlers[channel] = (id, handler)
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            if self.streamHandlers[channel]?.0 == id {
                self.streamHandlers.removeValue(forKey: channel)
            }
            self.lock.unlock()
        }
    }

    // Subscribe and yield the initial snapshot under the same lock as updates.
    // These observers survive stop/start and finish when their client is released.
    var stateStream: AsyncStream<ConnectionState> {
        AsyncStream { continuation in
            let id = lock.withLock {
                let id = nextListenerId
                nextListenerId += 1
                stateStreams[id] = continuation
                continuation.yield(currentState)
                return id
            }
            continuation.onTermination = { [weak self] _ in
                guard let self else { return }
                self.lock.withLock { _ = self.stateStreams.removeValue(forKey: id) }
            }
        }
    }

    var peersStream: AsyncStream<[PeerInfo]> {
        AsyncStream { continuation in
            let id = lock.withLock {
                let id = nextListenerId
                nextListenerId += 1
                peerStreams[id] = continuation
                continuation.yield(currentPeers)
                return id
            }
            continuation.onTermination = { [weak self] _ in
                guard let self else { return }
                self.lock.withLock { _ = self.peerStreams.removeValue(forKey: id) }
            }
        }
    }

    func onStateChanged(listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        stateListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.stateListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    func onPeersChanged(listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        peersListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.peersListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    // MARK: - Link & Protocol Handling

    internal func handleLinkOpened(_ link: FrameLink) {
        let cfg: ConnektConfig
        let handshakeSessionId: String
        let handshakeLastRxSeq: UInt64
        lock.lock()
        guard started, !(link.kind == .lan && (Task.isCancelled || pauseAutomaticLanLocked)) else {
            lock.unlock()
            link.close()
            return
        }
        pendingLinks[link.linkId] = link
        handshakeSessionId = currentSessionId
        handshakeLastRxSeq = reliableSession.lastContiguousSeq
        pendingHandshakes[link.linkId] = PendingHandshake(
            sessionId: handshakeSessionId,
            epoch: scheduler.currentSessionEpoch,
            startedAfterConnect: hasConnectedOnce
        )
        cfg = config
        let timeout = Self.nanoseconds(cfg.handshakeTimeoutMs)
        linkTasks[link.linkId] = Task { [weak self, weak link] in
            try? await Task.sleep(nanoseconds: timeout)
            guard !Task.isCancelled, let self, let link else { return }
            // Claim the pending link under the same lock as HELLO_ACK. A late timer
            // must never close a connection whose handshake already succeeded.
            let expired = self.lock.withLock {
                guard self.pendingLinks[link.linkId] === link else { return false }
                self.pendingLinks.removeValue(forKey: link.linkId)
                self.pendingHandshakes.removeValue(forKey: link.linkId)
                self.linkTasks.removeValue(forKey: link.linkId)
                return true
            }
            if expired { link.close() }
        }
        lock.unlock()

        let hello = buildHelloHeader(
            transport: link.kind,
            config: cfg,
            sessionId: handshakeSessionId,
            lastRxSeq: handshakeLastRxSeq
        )
        guard let frame = try? Frame.withJsonHeader(type: .hello, headerObj: hello) else {
            link.close()
            return
        }
        do {
            try link.sendFrame(frame)
        } catch {
            link.close()
        }
    }

    internal func handleLinkClosed(_ link: FrameLink) {
        var failInFlightFn: (@Sendable () -> Void)? = nil
        var failScheduledFn: (@Sendable () -> Void)? = nil
        let hbTask: Task<Void, Never>?
        let shouldTriggerFailoverLan: Bool
        var shouldRequestAck = false
        var shouldTriggerPump = false
        let oldGrace: Task<Void, Never>?

        lock.lock()
        if pendingLinks[link.linkId] === link {
            pendingLinks.removeValue(forKey: link.linkId)
            pendingHandshakes.removeValue(forKey: link.linkId)
        }
        let prevHighestAuthLinkId = authenticatedLinks.values
            .max(by: { $0.kind.priority < $1.kind.priority })?.linkId
        let wasAuthenticated = authenticatedLinks[link.kind] === link
        let wasActiveLink = wasAuthenticated && (prevHighestAuthLinkId == link.linkId)
        if wasAuthenticated {
            authenticatedLinks.removeValue(forKey: link.kind)
        }
        hbTask = linkTasks.removeValue(forKey: link.linkId)
        lastRead.removeValue(forKey: link.linkId)
        shouldTriggerFailoverLan = started && wasAuthenticated
            && link.kind == .usbmux
            && lanEnabledRuntime
            && config.lanAutoSwitch == .onUsbDisconnect
            && lanLoopTask == nil

        var graceToCancel: Task<Void, Never>? = nil
        if wasAuthenticated && reliableMode {
            if !authenticatedLinks.isEmpty {
                if wasActiveLink {
                    reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                    shouldRequestAck = true
                }
            } else if started && config.sessionResumeTimeoutMs > 0 {
                inGraceWindow = true
                reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                graceToCancel = graceTask
                let timeoutNs = Self.nanoseconds(config.sessionResumeTimeoutMs)
                graceTask = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: timeoutNs)
                    guard !Task.isCancelled, let self else { return }
                    let expiryCleanup: ((@Sendable () -> Void), (@Sendable () -> Void))? = self.lock.withLock {
                        guard self.inGraceWindow && self.authenticatedLinks.isEmpty else {
                            return nil
                        }
                        let reason = "Session resume grace window expired"
                        self.inGraceWindow = false
                        self.graceTask = nil
                        self.hasConnectedOnce = false
                        self.observedInitialSessionStart = false
                        self.currentHubId = nil
                        self.currentSessionId = Self.generateSessionId()
                        self.reliableSession.reset()
                        let inFlight = self.detachInFlightOperationsLocked(reason: reason)
                        let scheduled = self.scheduler.detachPendingEntriesForFailure(reason: reason)
                        return (inFlight, scheduled)
                    }
                    if let (failInFlight, failScheduled) = expiryCleanup {
                        failInFlight()
                        failScheduled()
                        self.recomputeConnectionState()
                    }
                }
                shouldTriggerPump = true
            } else {
                let reason = "All transport links disconnected"
                hasConnectedOnce = false
                observedInitialSessionStart = false
                currentHubId = nil
                currentSessionId = Self.generateSessionId()
                reliableSession.reset()
                failInFlightFn = detachInFlightOperationsLocked(reason: reason)
                failScheduledFn = scheduler.detachPendingEntriesForFailure(reason: reason)
            }
        } else if !reliableMode && wasAuthenticated && authenticatedLinks.isEmpty {
            let reason = "All transport links disconnected"
            currentHubId = nil
            failInFlightFn = detachInFlightOperationsLocked(reason: reason)
            failScheduledFn = scheduler.detachPendingEntriesForFailure(reason: reason)
        }
        oldGrace = graceToCancel
        lock.unlock()

        link.close()
        hbTask?.cancel()
        oldGrace?.cancel()
        failInFlightFn?()
        failScheduledFn?()
        if shouldRequestAck {
            scheduler.requestImmediateAck()
        } else if shouldTriggerPump {
            scheduler.triggerPump()
        }
        recomputeConnectionState()

        if shouldTriggerFailoverLan {
            startLanReconnectLoop()
        }
    }

    @discardableResult
    private func recordActivityLocked(_ link: FrameLink) -> Bool {
        guard started, authenticatedLinks[link.kind] === link, link.isOpen else { return false }
        lastRead[link.linkId] = DispatchTime.now().uptimeNanoseconds
        return true
    }

    internal func handleFrame(_ link: FrameLink, _ frame: Frame) {
        switch frame.type {
        case .helloAck:
            guard let ack = try? frame.parseHeader(HelloAckHeader.self), ack.acceptedPeerId == peerId else {
                handleLinkClosed(link)
                return
            }
            var linksToClose: [FrameLink] = []
            let cfg: ConnektConfig
            let sessionStore: EndpointIdentityStore
            let shouldStartHotStandbyLan: Bool
            var pausedLanTask: Task<Void, Never>?
            var pausedLanLinks: [FrameLink] = []
            let oldGraceTask: Task<Void, Never>?
            var failStaleInFlight: (@Sendable () -> Void)? = nil
            var failStaleScheduler: (@Sendable () -> Void)? = nil
            var shouldRequestAck = false
            var shouldTriggerPump = false

            lock.lock()
            guard pendingLinks[link.linkId] === link else {
                // Duplicate ACKs must not reset an established session or revive a replaced link.
                let alreadyConnected = recordActivityLocked(link)
                lock.unlock()
                if !alreadyConnected { link.close() }
                return
            }
            pendingLinks.removeValue(forKey: link.linkId)
            linkTasks.removeValue(forKey: link.linkId)?.cancel()
            guard let handshake = pendingHandshakes.removeValue(forKey: link.linkId),
                  started, link.isOpen, handshake.sessionId == currentSessionId,
                  appIdsMatch(config.appId, ack.appId),
                  handshake.epoch == scheduler.currentSessionEpoch else {
                lock.unlock()
                link.close()
                return
            }

            // A2: Protect a healthy higher-priority primary transport (e.g. USB) from being
            // displaced or reset by an unrelated lower-priority standby transport (e.g. LAN
            // connecting to a different Hub or failing to resume the active session).
            let healthyPrimary = authenticatedLinks.values
                .filter { $0.isOpen && $0.linkId != link.linkId }
                .max(by: { $0.kind.priority < $1.kind.priority })
            let isLowerPriorityStandby = healthyPrimary != nil
                && link.kind.priority < healthyPrimary!.kind.priority
            let wasInGrace = inGraceWindow
            let isResumed = ack.resumed == true
            let startedAfterConnect = handshake.startedAfterConnect
            let ackHubId = ack.hubId.trimmingCharacters(in: .whitespacesAndNewlines)
            let hubIdMismatch = currentHubId != nil && ackHubId != currentHubId
            let wouldResetReliable = ack.supportsReliableFailover
                && !isResumed
                && (observedInitialSessionStart || wasInGrace || startedAfterConnect)
            let modeMismatchWithHealthyPrimary = healthyPrimary != nil
                && (reliableMode != ack.supportsReliableFailover)
            if (isLowerPriorityStandby && (hubIdMismatch || wouldResetReliable || modeMismatchWithHealthyPrimary))
                || (hubIdMismatch && isResumed) {
                lock.unlock()
                link.close()
                return
            }

            // Compare actual link IDs (not TransportKind) so same-kind active replacements
            // (e.g. USB -> USB or LAN -> LAN) reliably trigger unacked-frame replay.
            let prevActiveLinkId = authenticatedLinks.values
                .max(by: { $0.kind.priority < $1.kind.priority })?.linkId
            oldGraceTask = graceTask
            graceTask = nil
            inGraceWindow = false

            var isFreshReset = false
            if ack.supportsReliableFailover {
                // Distinguish a genuine Hub restart / session expiry from a delayed sibling link's
                // initial HELLO_ACK(resumed=false) arriving after another link in the same startup
                // wave already received HELLO_ACK(resumed=true).
                isFreshReset = wouldResetReliable || hubIdMismatch || modeMismatchWithHealthyPrimary
                if isFreshReset {
                    let staleReason = "Hub session expired; reconnected with fresh session"
                    reliableSession.reset()
                    failStaleInFlight = detachInFlightOperationsLocked(reason: staleReason)
                    failStaleScheduler = scheduler.detachPendingEntriesForFailure(reason: staleReason)
                    for existing in authenticatedLinks.values where existing.linkId != link.linkId {
                        linksToClose.append(existing)
                    }
                    authenticatedLinks.removeAll()
                    observedInitialSessionStart = true
                } else if !isResumed {
                    observedInitialSessionStart = true
                }
                reliableMode = true
                hasConnectedOnce = true
            } else {
                if reliableMode || hasConnectedOnce || hubIdMismatch {
                    let downgradeReason = "Hub session reset; reconnected without reliable failover"
                    reliableSession.reset()
                    failStaleInFlight = detachInFlightOperationsLocked(reason: downgradeReason)
                    failStaleScheduler = scheduler.detachPendingEntriesForFailure(reason: downgradeReason)
                    for existing in authenticatedLinks.values where existing.linkId != link.linkId {
                        linksToClose.append(existing)
                    }
                    authenticatedLinks.removeAll()
                }
                reliableMode = false
                hasConnectedOnce = false
                observedInitialSessionStart = false
            }

            if isFreshReset || currentHubId == nil || !ack.supportsReliableFailover {
                currentHubId = ackHubId.isEmpty ? nil : ackHubId
            }

            if let replaced = authenticatedLinks[link.kind], replaced.linkId != link.linkId {
                linksToClose.append(replaced)
            }
            authenticatedLinks[link.kind] = link
            cfg = config
            sessionStore = store
            if link.kind == .usbmux && pauseAutomaticLanLocked {
                pausedLanTask = lanLoopTask
                lanLoopTask = nil
                pausedLanLinks = lanLinksLocked()
            }
            shouldStartHotStandbyLan = link.kind == .usbmux
                && lanEnabledRuntime
                && cfg.lanAutoSwitch == .hotStandby
                && lanLoopTask == nil

            if reliableMode {
                let newActiveLinkId = authenticatedLinks.values
                    .filter { $0.isOpen }
                    .max(by: { $0.kind.priority < $1.kind.priority })?.linkId
                if isResumed {
                    let remoteRxSeq = ack.lastRxSeq ?? 0
                    let activeLinkChanged = (prevActiveLinkId == nil && reliableSession.unackedCount > 0)
                        || (prevActiveLinkId != nil && prevActiveLinkId != newActiveLinkId)
                    if wasInGrace || activeLinkChanged {
                        reliableSession.prepareReplay(remoteLastRxSeq: remoteRxSeq)
                        shouldRequestAck = true
                    } else {
                        reliableSession.onAck(remoteRxSeq)
                        shouldTriggerPump = true
                    }
                } else if !isFreshReset && prevActiveLinkId != nil && prevActiveLinkId != newActiveLinkId {
                    // Delayed initial HELLO_ACK(resumed=false) from the initial dual-link wave promoted
                    // over an already-active sibling link: ignore ack.lastRxSeq (0) and replay unacked frames.
                    reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                    shouldRequestAck = true
                } else {
                    // Fresh non-resumed session (initial connect or Hub restart): never apply ack.lastRxSeq.
                    shouldTriggerPump = true
                }
            }
            startHeartbeatLocked(for: link, intervalMs: ack.heartbeatIntervalMs)
            ensureReliableWatchdogLocked()
            lock.unlock()

            oldGraceTask?.cancel()
            pausedLanTask?.cancel()
            for lan in pausedLanLinks { handleLinkClosed(lan) }
            failStaleInFlight?()
            failStaleScheduler?()
            for staleLink in linksToClose {
                staleLink.close()
            }
            if let urls = ack.lanUrls {
                for url in urls.reversed() {
                    sessionStore.promoteLanUrl(url)
                }
            }
            if shouldRequestAck {
                scheduler.requestImmediateAck()
            } else if shouldTriggerPump {
                scheduler.triggerPump()
            }
            recomputeConnectionState()

            if shouldStartHotStandbyLan {
                startLanReconnectLoop()
            }

        case .ack:
            guard let ackSeq = frame.ackSeq() else { return }
            let progressed = lock.withLock {
                recordActivityLocked(link) && reliableMode && reliableSession.onAck(ackSeq) > 0
            }
            if progressed { scheduler.triggerPump() }

        case .ping:
            guard lock.withLock({ recordActivityLocked(link) }) else { return }
            scheduler.enqueueBestEffort(Frame(type: .pong), forceHigh: true, explicitLink: link)

        case .pong:
            lock.withLock { _ = recordActivityLocked(link) }

        case .peerList:
            guard let list = try? frame.parseHeader(PeerListHeader.self) else { return }
            let mapped = list.peers.map { $0.toPublic() }
            emitPeers(mapped, from: link)

        case .hello:
            break

        case .data, .req, .resp, .streamOpen, .streamChunk, .streamClose:
            if frame.hasSeq { inboundDispatchLock.lock() }
            defer { if frame.hasSeq { inboundDispatchLock.unlock() } }
            lock.lock()
            guard recordActivityLocked(link) else {
                lock.unlock()
                return
            }
            let epoch = scheduler.currentSessionEpoch
            let replyLink: FrameLink? = reliableMode ? nil : link
            let (ready, shouldAck) = reliableMode && frame.hasSeq
                ? reliableSession.onInboundFrame(frame)
                : ([frame], false)
            if frame.hasSeq && !shouldAck { ensureReliableWatchdogLocked() }
            lock.unlock()

            for ordered in ready {
                guard scheduler.currentSessionEpoch == epoch else { break }
                dispatchBusinessFrame(ordered, epoch: epoch, replyLink: replyLink)
            }
            if shouldAck {
                scheduler.requestImmediateAck()
            } else if frame.hasSeq && reliableSession.hasPendingAck {
                scheduler.triggerPump()
            }
        }
    }

    // Decoding and user callbacks run outside the session lock. Recheck the epoch at
    // each state change so a concurrent Hub restart cannot reuse a request or stream ID.
    private func withSession<T>(_ epoch: UInt64, _ body: () -> T?) -> T? {
        lock.withLock {
            guard started, scheduler.currentSessionEpoch == epoch else { return nil }
            return body()
        }
    }

    private func dispatchBusinessFrame(_ frame: Frame, epoch: UInt64, replyLink: FrameLink?) {
        switch frame.type {
        case .data:
            guard let route = try? frame.parseHeader(RouteHeader.self) else { return }
            let ch = route.ch ?? ""
            let msg = IncomingMessage(
                src: route.src ?? "",
                dst: route.dst ?? "",
                channel: ch,
                payload: Payload(frame.payload)
            )
            guard let (channelListeners, globalListeners) = withSession(epoch, {
                (Array((messageListeners[ch] ?? [:]).values), Array(anyMessageListeners.values))
            }) else { return }
            for l in globalListeners { l(msg) }
            for l in channelListeners { l(msg) }

        case .req:
            guard let route = try? frame.parseHeader(RouteHeader.self) else { return }
            let ch = route.ch ?? ""
            let req = IncomingRequest(
                reqId: frame.reqId,
                src: route.src ?? "",
                channel: ch,
                payload: Payload(frame.payload)
            )
            dispatchIncomingRequest(req, epoch: epoch, replyLink: replyLink)

        case .resp:
            guard let box = withSession(epoch, {
                pendingRequests.removeValue(forKey: frame.reqId)
            }) else { return }

            if frame.isError {
                let hdr = try? frame.parseHeader(RouteHeader.self)
                let code = ErrorCode.fromWire(hdr?.errCode)
                let msg = hdr?.errMsg ?? "Request failed"
                box.resume(with: .failure(ConnektError(code, msg)))
            } else {
                box.resume(with: .success(Payload(frame.payload)))
            }

        case .streamOpen:
            guard let route = try? frame.parseHeader(RouteHeader.self) else { return }
            let ch = route.ch ?? ""
            let sid = frame.streamId
            let handler: (@Sendable (InboundStream) async -> Void)?
            lock.lock()
            handler = streamHandlers[ch]?.1
            lock.unlock()

            guard let handler else {
                terminateInboundStream(
                    streamId: sid,
                    channel: ch,
                    epoch: epoch,
                    code: .noHandler,
                    reason: "No stream handler registered for channel '\(ch)'"
                )
                return
            }

            let stream = InboundStream(
                streamId: sid,
                src: route.src ?? "",
                channel: ch,
                meta: route.meta ?? [:],
                terminateUpstreamFn: { [weak self] streamId, code, reason in
                    self?.terminateInboundStream(streamId: streamId, channel: ch, epoch: epoch, code: code, reason: reason)
                }
            )
            guard withSession(epoch, {
                inboundStreams[sid] = stream
                return true
            }) == true else { return }

            Task { [weak self] in
                await handler(stream)
                if !stream.isFinished {
                    stream.cancel(reason: "stream handler returned before EOF")
                }
                self?.lock.withLock {
                    if self?.inboundStreams[sid] === stream {
                        self?.inboundStreams.removeValue(forKey: sid)
                    }
                }
            }

        case .streamChunk:
            let inbound = withSession(epoch) { inboundStreams[frame.streamId] }
            inbound?.pushChunk(frame.payload)

        case .streamClose:
            let sid = frame.streamId
            let hdr = frame.isError ? (try? frame.parseHeader(RouteHeader.self)) : nil
            let errCode = ErrorCode.fromWire(hdr?.errCode)
            let errMsg = hdr?.errMsg ?? "Stream closed with error"

            // Clean EOF (`!isError`) can ONLY close an inbound stream from the Hub/sender.
            if !frame.isError {
                let inbound = withSession(epoch) { inboundStreams.removeValue(forKey: sid) }
                inbound?.finish(error: nil)
                return
            }

            // Error close disambiguates direction by stream_id parity (ODD = client outbound,
            // EVEN = hub inbound), with fallback to the opposite table for legacy hubs.
            let preferOutbound = (sid & 1) == 1
            let outbound: OutboundStream?
            let inbound: InboundStream?
            lock.lock()
            guard started, scheduler.currentSessionEpoch == epoch else {
                lock.unlock()
                return
            }
            if preferOutbound {
                outbound = outboundStreams.removeValue(forKey: sid)
                inbound = outbound == nil ? inboundStreams.removeValue(forKey: sid) : nil
            } else {
                inbound = inboundStreams.removeValue(forKey: sid)
                outbound = inbound == nil ? outboundStreams.removeValue(forKey: sid) : nil
            }
            lock.unlock()

            if let outbound {
                outbound.onRemoteTerminated(code: errCode, message: errMsg)
            } else if let inbound {
                inbound.finish(error: ConnektError(errCode, errMsg))
            }

        case .hello, .helloAck, .ping, .pong, .peerList, .ack:
            break
        }
    }

    private func dispatchIncomingRequest(_ req: IncomingRequest, epoch: UInt64, replyLink: FrameLink?) {
        lock.lock()
        defer { lock.unlock() }
        guard started, scheduler.currentSessionEpoch == epoch else { return }
        // Capture the handler at receipt, so replacing a subscription cannot redirect
        // an earlier request. Do not retain the session while awaiting application code.
        let handler = requestHandlers[req.channel]?.1
        let id = nextListenerId
        nextListenerId += 1
        let scheduler: OutboundScheduler = self.scheduler
        incomingRequests[id] = Task { [weak self, peerId] in
            defer { self?.finishIncomingRequest(id) }
            guard !Task.isCancelled, scheduler.currentSessionEpoch == epoch else { return }
            do {
                guard let handler else {
                    throw ConnektError(.noHandler, "No request handler registered for '\(req.channel)'")
                }
                let payload = try await handler(req)
                let response = try Frame.withJsonHeader(
                    type: .resp,
                    headerObj: RouteHeader(src: peerId, dst: req.src, ch: req.channel),
                    payload: payload.bytes,
                    reqId: req.reqId
                )
                // The scheduler validates the original epoch while queueing. Reliable sessions can
                // switch links, but a legacy response belongs only to the link that sent the request.
                try await scheduler.enqueueReliable(response, explicitLink: replyLink, expectedEpoch: epoch)
            } catch {
                let err = error as? ConnektError ?? ConnektError(.handlerError, error.localizedDescription)
                let header = RouteHeader(
                    src: peerId, dst: req.src, ch: req.channel,
                    errCode: err.code.rawValue, errMsg: err.message
                )
                let frame = Frame.errorReply(type: .resp, header: header, reqId: req.reqId)
                try? await scheduler.enqueueReliable(frame, forceHigh: true, explicitLink: replyLink, expectedEpoch: epoch)
            }
        }
    }

    private func finishIncomingRequest(_ id: UInt64) {
        lock.withLock { _ = incomingRequests.removeValue(forKey: id) }
    }

    // MARK: - LAN Reconnect & Bonjour Discovery

    private func startBonjourBrowser(appId: String?, session: String) {
        let browser = BonjourHubBrowser(appId: appId) { [weak self] urls in
            guard let self else { return }
            self.lock.lock()
            defer { self.lock.unlock() }
            guard self.started, self.bonjourBrowser != nil, appIdsMatch(self.config.appId, appId) else { return }
            for url in urls {
                if !self.discoveredLanUrls.contains(url) {
                    self.discoveredLanUrls.insert(url, at: 0)
                }
            }
        }
        lock.withLock {
            guard started, currentSessionId == session, lanEnabledRuntime else { return }
            bonjourBrowser = browser
            browser.start()
        }
    }

    private var pauseAutomaticLanLocked: Bool {
        !manualLanConnection && config.lanAutoSwitch == .onUsbDisconnect
            && authenticatedLinks[.usbmux] != nil
    }

    private func startLanReconnectLoop(replacingWith initialUrl: String? = nil) {
        lock.lock()
        if lanLoopTask != nil || !started || !lanEnabledRuntime || pauseAutomaticLanLocked {
            lock.unlock()
            return
        }
        lanLoopTask = Task { [weak self] in
            if let raw = initialUrl, let url = URL(string: raw), !Task.isCancelled {
                _ = await self?.attemptLanConnection(url: url, rawUrl: raw)
            }
            // Keep only a weak reference across sleeps. A long-running instance
            // method here would retain the session for the entire reconnect loop.
            var backoffMs: UInt64 = 500
            while !Task.isCancelled {
                guard let (hasLanLink, maxBackoff) = self?.lanReconnectState() else { return }

                if hasLanLink {
                    backoffMs = 500
                    try? await Task.sleep(nanoseconds: 500_000_000)
                    continue
                }

                guard let candidates = self?.collectLanCandidates() else { return }
                if candidates.isEmpty {
                    try? await Task.sleep(nanoseconds: 600_000_000)
                    continue
                }

                var connected = false
                for rawUrl in candidates {
                    if Task.isCancelled { return }
                    guard let url = URL(string: rawUrl) else { continue }
                    if await self?.attemptLanConnection(url: url, rawUrl: rawUrl) == true {
                        connected = true
                        backoffMs = 500
                        break
                    }
                }

                if !connected {
                    try? await Task.sleep(nanoseconds: Self.nanoseconds(backoffMs))
                    backoffMs = min(backoffMs * 2, maxBackoff)
                }
            }
        }
        lock.unlock()
    }

    private func lanReconnectState() -> (Bool, UInt64)? {
        lock.withLock {
            guard started, lanEnabledRuntime, !pauseAutomaticLanLocked else { return nil }
            return (authenticatedLinks[.lan]?.isOpen == true, UInt64(max(1000, config.maxReconnectDelayMs)))
        }
    }

    private func collectLanCandidates() -> [String] {
        lock.lock()
        let explicit = explicitLanUrl
        let cfgUrl = config.lanServerUrl
        let bonjour = discoveredLanUrls
        let sessionStore = store
        lock.unlock()

        var out: [String] = []
        let appendUnique: (String?) -> Void = { raw in
            guard let raw else { return }
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if (trimmed.hasPrefix("ws://") || trimmed.hasPrefix("wss://")) && !out.contains(trimmed) {
                out.append(trimmed)
            }
        }
        appendUnique(explicit)
        appendUnique(cfgUrl)
        for u in bonjour { appendUnique(u) }
        for u in sessionStore.loadLanUrls() { appendUnique(u) }
        return out
    }

    private func attemptLanConnection(url: URL, rawUrl: String) async -> Bool {
        let wsTask = urlSession.webSocketTask(with: url)
        wsTask.maximumMessageSize = ProtocolConstants.maxPayloadLen + Int(UInt16.max)
            + ProtocolConstants.fixedHeaderLen + ProtocolConstants.seqFieldLen
        let linkId = allocLinkId()
        let link = WebSocketFrameLink(
            linkId: linkId,
            task: wsTask,
            onFrame: { [weak self] l, frame in self?.handleFrame(l, frame) },
            onClosed: { [weak self] l in self?.handleLinkClosed(l) }
        )

        wsTask.resume()
        handleLinkOpened(link)
        link.startReceiving()

        // The handshake timer closes unresponsive links on both transports.
        while !Task.isCancelled {
            let acceptedStore = lock.withLock { authenticatedLinks[.lan]?.linkId == linkId ? store : nil }
            if let acceptedStore {
                acceptedStore.promoteLanUrl(rawUrl)
                return true
            }
            if !link.isOpen {
                return false
            }
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
        // A replacement request can cancel the loop just after the ACK was accepted.
        if lock.withLock({ authenticatedLinks[.lan] === link }) { return true }
        link.close()
        return false
    }

    // MARK: - Helpers

    private func isReliableModeActive() -> Bool {
        lock.withLock { reliableMode }
    }

    private func isGraceWindowActive() -> Bool {
        lock.withLock { inGraceWindow }
    }

    private var hasActiveOrGraceSessionLocked: Bool {
        authenticatedLinks.values.contains(where: { $0.isOpen }) || (reliableMode && inGraceWindow)
    }

    // Keep sends bound to their original Hub while still allowing USB/Wi-Fi migration.
    private func activeSessionEpoch() -> UInt64? {
        lock.withLock { hasActiveOrGraceSessionLocked ? scheduler.currentSessionEpoch : nil }
    }

    // Poll only while an ACK needs flushing or an unacknowledged send has a
    // standby link. An idle client should not wake up every 20 ms.
    private var needsWatchdogLocked: Bool {
        started && reliableMode && !authenticatedLinks.isEmpty &&
            (reliableSession.hasPendingAck ||
             (authenticatedLinks.count >= 2 && reliableSession.unackedCount > 0))
    }

    private func ensureReliableWatchdogLocked() {
        guard watchdogTask == nil, needsWatchdogLocked else { return }
        watchdogTask = Task { [weak self] in
            let tickNs = Self.nanoseconds(ReliableSession.ackFlushIntervalMs)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: tickNs)
                guard let self else { return }
                let work: (flush: Bool, stalled: FrameLink?)? = self.lock.withLock {
                    guard !Task.isCancelled else { return nil }
                    guard self.needsWatchdogLocked else {
                        self.watchdogTask = nil
                        return nil
                    }
                    if self.authenticatedLinks.count >= 2,
                       let stalledMs = self.reliableSession.stallDurationMs(),
                       stalledMs >= Double(self.config.ackStallTimeoutMs),
                       self.authenticatedLinks.values.allSatisfy({ $0.isOpen }) {
                        return (false, self.selectActiveLinkLocked())
                    }
                    return (self.reliableSession.hasPendingAck, nil)
                }
                guard let work else { return }
                if let stalled = work.stalled { self.handleLinkClosed(stalled) }
                if work.flush { self.scheduler.triggerPump() }
            }
        }
    }

    private static func nanoseconds<T: BinaryInteger>(_ milliseconds: T) -> UInt64 {
        let ms = min(max(1, UInt64(clamping: milliseconds)), UInt64.max / 1_000_000)
        return ms * 1_000_000
    }

    private func startHeartbeatLocked(for link: FrameLink, intervalMs: Int64) {
        let period = Self.nanoseconds(max(2_000, intervalMs))
        let timeout = config.readTimeoutMs > 0 ? Self.nanoseconds(config.readTimeoutMs) : UInt64.max
        let start = DispatchTime.now().uptimeNanoseconds
        lastRead[link.linkId] = start
        linkTasks[link.linkId] = Task { [weak self, weak link] in
            var lastPing = start
            var delay = min(period, timeout)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: delay)
                guard !Task.isCancelled, let self, let link, link.isOpen else { return }
                let last = self.lock.withLock { self.lastRead[link.linkId] }
                guard let last else { return }
                let now = DispatchTime.now().uptimeNanoseconds
                if now - last >= timeout {
                    self.handleLinkClosed(link)
                    return
                }
                if now - lastPing >= period {
                    do {
                        try link.sendFrame(Frame(type: .ping))
                    } catch {
                        self.handleLinkClosed(link)
                        return
                    }
                    lastPing = now
                }
                delay = min(period - (now - lastPing), timeout - (now - last))
            }
        }
    }

    private func selectActiveLinkLocked() -> FrameLink? {
        authenticatedLinks.values
            .filter { $0.isOpen }
            .max(by: { $0.kind.priority < $1.kind.priority })
    }

    private func selectActiveLink() -> FrameLink? {
        lock.withLock { selectActiveLinkLocked() }
    }

    private func selectActiveLink(matchingEpoch expectedEpoch: UInt64) -> FrameLink? {
        lock.withLock {
            guard started, scheduler.currentSessionEpoch == expectedEpoch else {
                return nil
            }
            return selectActiveLinkLocked()
        }
    }

    private func stampAndSelectActiveLink(
        frame: Frame,
        expectedEpoch: UInt64
    ) -> OutboundScheduler.StampAndSelectResult {
        lock.withLock {
            guard started, reliableMode else {
                return .offline("ConnektClient is not in reliable mode")
            }
            guard scheduler.currentSessionEpoch == expectedEpoch else {
                return .offline("Hub session expired; reconnected with fresh session")
            }
            if let target = selectActiveLinkLocked() {
                let stamped = reliableSession.stampAndRecord(frame)
                if authenticatedLinks.count >= 2 { ensureReliableWatchdogLocked() }
                return .send(stamped, target)
            }
            if inGraceWindow {
                _ = reliableSession.stampAndRecord(frame)
                reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                return .parkedInGrace
            }
            return .offline("ConnektClient is not connected")
        }
    }

    private func recomputeConnectionState() {
        let next: ConnectionState
        lock.lock()
        let active = authenticatedLinks.values
            .filter { $0.isOpen }
            .sorted { $0.kind.priority > $1.kind.priority }
        if let top = active.first {
            next = .connected(activeTransport: top.kind, allTransports: active.map(\.kind))
        } else {
            next = started ? .connecting : .disconnected
        }
        guard currentState != next else {
            lock.unlock()
            return
        }
        currentState = next
        for stream in stateStreams.values { stream.yield(next) }
        let listeners = Array(stateListeners.values)
        lock.unlock()
        for listener in listeners { listener(next) }
    }

    private func detachInFlightOperationsLocked(reason: String) -> (@Sendable () -> Void) {
        let reqs = Array(pendingRequests.values)
        pendingRequests.removeAll()
        let handlers = Array(incomingRequests.values)
        incomingRequests.removeAll()
        let clearPeers = !currentPeers.isEmpty || !started
        let observers = clearPeers ? Array(peersListeners.values) : []
        if clearPeers {
            currentPeers = []
            for stream in peerStreams.values { stream.yield([]) }
        }
        let outStreams = Array(outboundStreams.values)
        outboundStreams.removeAll()
        let inStreams = Array(inboundStreams.values)
        inboundStreams.removeAll()

        let err = ConnektError(.peerOffline, reason)
        return { [weak self] in
            for handler in handlers { handler.cancel() }
            if !observers.isEmpty, self?.peers.isEmpty == true {
                for observer in observers { observer([]) }
            }
            for box in reqs {
                box.resume(with: .failure(err))
            }
            for s in outStreams {
                s.onRemoteTerminated(code: .peerOffline, message: reason)
            }
            for s in inStreams {
                s.finish(error: err)
            }
        }
    }

    private func emitPeers(_ next: [PeerInfo], from link: FrameLink) {
        let listeners: [@Sendable ([PeerInfo]) -> Void]
        lock.lock()
        guard recordActivityLocked(link) else {
            lock.unlock()
            return
        }
        currentPeers = next
        for stream in peerStreams.values { stream.yield(next) }
        listeners = Array(peersListeners.values)
        lock.unlock()
        for l in listeners { l(next) }
    }

    private func buildHelloHeader(
        transport: TransportKind,
        config: ConnektConfig,
        sessionId: String,
        lastRxSeq: UInt64
    ) -> HelloHeader {
        let bundleId = Bundle.main.bundleIdentifier ?? "dev.mobra.connekt.ios"
        let displayName = config.appName
            ?? (Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String)
            ?? (Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String)
            ?? ProcessInfo.processInfo.processName
        let osVer = ProcessInfo.processInfo.operatingSystemVersion
        let osVersionStr = "\(osVer.majorVersion).\(osVer.minorVersion).\(osVer.patchVersion)"
        #if os(iOS)
        let platformName = "ios"
        let modelName = hardwareModelIdentifier()
        #else
        let platformName = "ios"
        let modelName = "macOS-SwiftTest"
        #endif
        return HelloHeader(
            appId: config.appId,
            peerId: peerId,
            deviceId: deviceId,
            packageName: bundleId,
            appName: displayName,
            processName: ProcessInfo.processInfo.processName,
            pid: Int(ProcessInfo.processInfo.processIdentifier),
            platform: platformName,
            model: modelName,
            manufacturer: "Apple",
            osVersion: osVersionStr,
            transport: transport.wireName,
            sdkVersion: ProtocolConstants.sdkVersion,
            sessionId: sessionId,
            caps: [ProtocolConstants.capReliableFailover],
            lastRxSeq: lastRxSeq
        )
    }

    private func hardwareModelIdentifier() -> String {
        var sysinfo = utsname()
        uname(&sysinfo)
        return withUnsafePointer(to: &sysinfo.machine) {
            $0.withMemoryRebound(to: CChar.self, capacity: 1) {
                String(validatingUTF8: $0) ?? "iPhone"
            }
        }
    }

    private func allocLinkId() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        let id = nextLinkIdSeq
        nextLinkIdSeq += 1
        return id
    }

    private func allocReqIdLocked() -> UInt32 {
        let id = nextReqId
        nextReqId = (nextReqId &+ 1) & 0x7FFF_FFFF
        if nextReqId == 0 { nextReqId = 1 }
        return id
    }

    /// Allocates an ODD non-zero stream ID (`1, 3, 5, ...`), disjoint from Hub-allocated EVEN IDs.
    private func allocStreamIdLocked() -> UInt32 {
        let id = nextStreamId | 1
        nextStreamId = ((id &+ 2) & 0x7FFF_FFFF) | 1
        return id
    }
}
