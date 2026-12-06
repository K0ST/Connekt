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
    private let store: EndpointIdentityStore

    private var started = false
    private var currentState: ConnectionState = .disconnected
    private var currentPeers: [PeerInfo] = []

    private var nextLinkIdSeq: UInt64 = 1
    private var nextListenerId: UInt64 = 1
    private var nextReqId: UInt32 = 1
    private var nextStreamId: UInt32 = 1

    private var pendingLinks: [UInt64: FrameLink] = [:]
    private var authenticatedLinks: [TransportKind: FrameLink] = [:]
    private var heartbeatTasks: [UInt64: Task<Void, Never>] = [:]

    private let reliableSession: ReliableSession
    private let inboundDispatchLock = NSLock()
    private var currentSessionId: String = ""
    private var reliableMode = false
    private var hasConnectedOnce = false
    private var inGraceWindow = false
    private var graceTask: Task<Void, Never>?
    private var watchdogTask: Task<Void, Never>?

    private var usbServer: UsbLoopbackServer?
    private var bonjourBrowser: BonjourHubBrowser?
    private var lanLoopTask: Task<Void, Never>?
    private var lanEnabledRuntime = false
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
    private var outboundStreams: [UInt32: OutboundStream] = [:]
    private var inboundStreams: [UInt32: InboundStream] = [:]

    private var messageListeners: [String: [UInt64: @Sendable (IncomingMessage) -> Void]] = [:]
    private var anyMessageListeners: [UInt64: @Sendable (IncomingMessage) -> Void] = [:]
    private var requestHandlers: [String: (UInt64, @Sendable (IncomingRequest) async throws -> Payload)] = [:]
    private var streamHandlers: [String: (UInt64, @Sendable (InboundStream) async -> Void)] = [:]
    private var stateListeners: [UInt64: @Sendable (ConnectionState) -> Void] = [:]
    private var peersListeners: [UInt64: @Sendable ([PeerInfo]) -> Void] = [:]

    init(config: ConnektConfig, ephemeralIdentity: Bool = false) {
        self.config = config
        self.store = EndpointIdentityStore(persistUrls: config.rememberLastLanUrl && !ephemeralIdentity)
        if ephemeralIdentity {
            let rand = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()
            self.peerId = "ios:\(rand)"
            self.deviceId = String(rand)
        } else {
            self.peerId = store.loadOrCreatePeerId()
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
        lock.lock()
        config = newConfig
        lock.unlock()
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
        currentSessionId = String(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16)).lowercased()
        reliableMode = false
        hasConnectedOnce = false
        inGraceWindow = false
        graceTask?.cancel()
        graceTask = nil
        watchdogTask?.cancel()
        watchdogTask = nil
        reliableSession.reset()
        lanEnabledRuntime = cfg.enableLan || cfg.lanServerUrl != nil
        if let explicit = cfg.lanServerUrl?.trimmingCharacters(in: .whitespacesAndNewlines), !explicit.isEmpty {
            explicitLanUrl = explicit
        }
        lock.unlock()

        scheduler.start()
        startReliableWatchdog()
        emitState(.connecting)

        if cfg.enableUsb {
            let srv = UsbLoopbackServer(
                portRange: cfg.usbPortRange,
                nextLinkId: { [weak self] in self?.allocLinkId() ?? 0 },
                onAccept: { [weak self] link in self?.handleLinkOpened(link) },
                onFrame: { [weak self] link, frame in self?.handleFrame(link, frame) },
                onClosed: { [weak self] link in self?.handleLinkClosed(link) }
            )
            lock.lock()
            usbServer = srv
            lock.unlock()
            srv.start()
        }

        if cfg.enableLan || cfg.lanServerUrl != nil {
            if cfg.enableLanDiscovery && cfg.lanServerUrl == nil {
                startBonjourBrowser()
            }
            let startLanNow = cfg.lanServerUrl != nil
                || cfg.lanAutoSwitch == .hotStandby
                || !cfg.enableUsb
                || cfg.lanAutoSwitch == .onUsbDisconnect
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
        started = false
        reliableMode = false
        hasConnectedOnce = false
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
        oldLanTask = lanLoopTask
        lanLoopTask = nil
        linksToClose = Array(pendingLinks.values) + Array(authenticatedLinks.values)
        pendingLinks.removeAll()
        authenticatedLinks.removeAll()
        hbTasks = Array(heartbeatTasks.values)
        heartbeatTasks.removeAll()
        currentPeers = []
        lock.unlock()

        reliableSession.reset()
        oldWatchdogTask?.cancel()
        oldGraceTask?.cancel()
        oldUsb?.stop()
        oldBonjour?.stop()
        oldLanTask?.cancel()
        for t in hbTasks { t.cancel() }
        scheduler.stop(reason: "ConnektClient stopped")
        for link in linksToClose { link.close() }

        failInFlightOperations(reason: "ConnektClient stopped")
        emitState(.disconnected)
        emitPeers([])
    }

    // MARK: - TransportController Runtime Escape Hatch

    func connectLan(_ url: String) {
        let trimmed = url.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        store.promoteLanUrl(trimmed)

        let oldLanLink: FrameLink?
        let oldTask: Task<Void, Never>?
        let isStarted: Bool
        lock.lock()
        explicitLanUrl = trimmed
        lanEnabledRuntime = true
        oldLanLink = authenticatedLinks.removeValue(forKey: .lan)
        oldTask = lanLoopTask
        lanLoopTask = nil
        isStarted = started
        lock.unlock()

        oldTask?.cancel()
        oldLanLink?.close()
        if isStarted {
            startLanReconnectLoop()
        }
    }

    func disconnectLan() {
        let oldLanLink: FrameLink?
        let oldTask: Task<Void, Never>?
        let oldBonjour: BonjourHubBrowser?
        lock.lock()
        lanEnabledRuntime = false
        explicitLanUrl = nil
        oldLanLink = authenticatedLinks.removeValue(forKey: .lan)
        oldTask = lanLoopTask
        lanLoopTask = nil
        oldBonjour = bonjourBrowser
        bonjourBrowser = nil
        lock.unlock()

        oldTask?.cancel()
        oldBonjour?.stop()
        oldLanLink?.close()
        recomputeConnectionState()
    }

    func cachedLanUrls() -> [String] {
        store.loadLanUrls()
    }

    func clearLanCache() {
        store.clearLanUrls()
    }

    // MARK: - Messaging, RPC & Streaming

    func post(channel: String, data: Data, to: String) -> Bool {
        guard hasActiveOrGraceSession() else { return false }
        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        guard let frame = try? Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data) else {
            return false
        }
        return scheduler.enqueueBestEffort(frame)
    }

    func postMany(channel: String, data: Data, to targets: [String]) -> Bool {
        guard !targets.isEmpty, hasActiveOrGraceSession() else { return false }
        let hdr = RouteHeader(src: peerId, dst: "", dsts: targets, ch: channel)
        guard let frame = try? Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data) else {
            return false
        }
        return scheduler.enqueueBestEffort(frame)
    }

    func send(channel: String, data: Data, to: String) async throws {
        guard hasActiveOrGraceSession() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        let frame = try Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data)
        try await scheduler.enqueueReliable(frame)
    }

    func sendMany(channel: String, data: Data, to targets: [String]) async throws {
        guard !targets.isEmpty else { return }
        guard hasActiveOrGraceSession() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let hdr = RouteHeader(src: peerId, dst: "", dsts: targets, ch: channel)
        let frame = try Frame.withJsonHeader(type: .data, headerObj: hdr, payload: data)
        try await scheduler.enqueueReliable(frame)
    }

    func request(channel: String, data: Data, to: String, timeoutMs: Int?) async throws -> Payload {
        guard hasActiveOrGraceSession() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let (effectiveTimeoutMs, reqId): (Int, UInt32) = lock.withLock {
            (timeoutMs ?? config.defaultRequestTimeoutMs, allocReqIdLocked())
        }

        let hdr = RouteHeader(src: peerId, dst: to, ch: channel)
        let frame = try Frame.withJsonHeader(type: .req, headerObj: hdr, payload: data, reqId: reqId)

        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Payload, Error>) in
                if Task.isCancelled {
                    cont.resume(throwing: CancellationError())
                    return
                }
                let box = PendingRequestBox(cont)
                lock.withLock { pendingRequests[reqId] = box }

                let nsTimeout = UInt64(max(1, effectiveTimeoutMs)) * 1_000_000
                let timerTask = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: nsTimeout)
                    guard !Task.isCancelled, let self else { return }
                    let expired = self.lock.withLock { self.pendingRequests.removeValue(forKey: reqId) }
                    expired?.resume(with: .failure(ConnektError(.timeout, "Request timed out after \(effectiveTimeoutMs)ms")))
                }

                let sendTask = Task { [weak self] in
                    guard let self else { return }
                    do {
                        try await self.scheduler.enqueueReliable(frame, shouldSend: { !box.isResolved })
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
        guard hasActiveOrGraceSession() else {
            throw ConnektError(.peerOffline, "ConnektClient is not connected")
        }
        let streamId: UInt32 = lock.withLock { allocStreamIdLocked() }

        let stream = OutboundStream(
            streamId: streamId,
            channel: channel,
            writeChunkFn: { [weak self] sid, chunk in
                guard let self else {
                    throw ConnektError(.peerOffline, "ConnektClient released")
                }
                guard self.hasActiveOrGraceSession() else {
                    throw ConnektError(.peerOffline, "ConnektClient is not connected")
                }
                let f = Frame(type: .streamChunk, streamId: sid, payload: chunk)
                try await self.scheduler.enqueueReliable(f, forceBulk: true)
            },
            tryWriteChunkFn: { [weak self] sid, chunk in
                guard let self, self.hasActiveOrGraceSession() else { return false }
                let f = Frame(type: .streamChunk, streamId: sid, payload: chunk)
                return self.scheduler.enqueueBestEffort(f, forceBulk: true)
            },
            closeFn: { [weak self] sid, errCode, reason in
                self?.closeOutboundStream(streamId: sid, channel: channel, errCode: errCode, reason: reason)
            }
        )

        lock.withLock { outboundStreams[streamId] = stream }

        let hdr = RouteHeader(
            src: peerId,
            dst: dst,
            dsts: (dsts?.isEmpty == false) ? dsts : nil,
            ch: channel,
            meta: meta.isEmpty ? nil : meta
        )
        let openFrame = try Frame.withJsonHeader(type: .streamOpen, headerObj: hdr, streamId: streamId)
        do {
            try await scheduler.enqueueReliable(openFrame, forceBulk: true)
            return stream
        } catch {
            lock.withLock { _ = outboundStreams.removeValue(forKey: streamId) }
            throw error
        }
    }

    private func closeOutboundStream(streamId: UInt32, channel: String, errCode: ErrorCode?, reason: String?) {
        lock.lock()
        outboundStreams.removeValue(forKey: streamId)
        lock.unlock()
        guard hasActiveOrGraceSession() else { return }
        let frame: Frame?
        if let errCode {
            let hdr = RouteHeader(src: peerId, dst: "", ch: channel, errCode: errCode.rawValue, errMsg: reason ?? errCode.rawValue)
            frame = try? Frame.withJsonHeader(type: .streamClose, headerObj: hdr, streamId: streamId, flags: ProtocolConstants.flagIsError)
        } else {
            frame = Frame(type: .streamClose, streamId: streamId)
        }
        guard let frame else { return }
        if !scheduler.enqueueBestEffort(frame, forceBulk: true) {
            Task { [weak self] in
                try? await self?.scheduler.enqueueReliable(frame, forceBulk: true)
            }
        }
    }

    private func terminateInboundStream(streamId: UInt32, channel: String, code: ErrorCode, reason: String) {
        lock.lock()
        inboundStreams.removeValue(forKey: streamId)
        lock.unlock()
        guard hasActiveOrGraceSession() else { return }
        let hdr = RouteHeader(src: peerId, dst: "", ch: channel, errCode: code.rawValue, errMsg: reason)
        if let f = try? Frame.withJsonHeader(type: .streamClose, headerObj: hdr, streamId: streamId, flags: ProtocolConstants.flagIsError) {
            scheduler.enqueueBestEffort(f, forceHigh: true)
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

    private func handleLinkOpened(_ link: FrameLink) {
        lock.lock()
        guard started else {
            lock.unlock()
            link.close()
            return
        }
        pendingLinks[link.linkId] = link
        let cfg = config
        lock.unlock()

        let hello = buildHelloHeader(transport: link.kind, config: cfg)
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

    private func handleLinkClosed(_ link: FrameLink) {
        let shouldFailInFlight: Bool
        let hbTask: Task<Void, Never>?
        let shouldTriggerFailoverLan: Bool
        var shouldRequestAck = false
        var shouldTriggerPump = false
        let oldGrace: Task<Void, Never>?

        lock.lock()
        pendingLinks.removeValue(forKey: link.linkId)
        let wasAuthenticated = authenticatedLinks[link.kind]?.linkId == link.linkId
        if wasAuthenticated {
            authenticatedLinks.removeValue(forKey: link.kind)
        }
        hbTask = heartbeatTasks.removeValue(forKey: link.linkId)
        shouldTriggerFailoverLan = started
            && link.kind == .usbmux
            && config.enableLan
            && config.lanAutoSwitch == .onUsbDisconnect
            && lanLoopTask == nil

        var graceToCancel: Task<Void, Never>? = nil
        if wasAuthenticated && reliableMode {
            if !authenticatedLinks.isEmpty {
                reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                shouldFailInFlight = false
                shouldRequestAck = true
            } else if started && config.sessionResumeTimeoutMs > 0 {
                inGraceWindow = true
                reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                graceToCancel = graceTask
                let timeoutNs = UInt64(config.sessionResumeTimeoutMs) * 1_000_000
                graceTask = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: timeoutNs)
                    guard !Task.isCancelled, let self else { return }
                    let expired: Bool = self.lock.withLock {
                        guard self.inGraceWindow && self.authenticatedLinks.isEmpty else {
                            return false
                        }
                        self.inGraceWindow = false
                        self.graceTask = nil
                        return true
                    }
                    if expired {
                        self.reliableSession.reset()
                        self.failInFlightOperations(reason: "Session resume grace window expired")
                        self.scheduler.failPendingEntries(reason: "Session resume grace window expired")
                        self.emitPeers([])
                        self.recomputeConnectionState()
                    }
                }
                shouldFailInFlight = false
                shouldTriggerPump = true
            } else {
                shouldFailInFlight = true
            }
        } else if !reliableMode {
            shouldFailInFlight = authenticatedLinks.isEmpty
        } else {
            shouldFailInFlight = false
        }
        oldGrace = graceToCancel
        lock.unlock()

        link.close()
        hbTask?.cancel()
        oldGrace?.cancel()
        if shouldFailInFlight {
            failInFlightOperations(reason: "All transport links disconnected")
        }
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

    private func handleFrame(_ link: FrameLink, _ frame: Frame) {
        switch frame.type {
        case .helloAck:
            guard let ack = try? frame.parseHeader(HelloAckHeader.self) else {
                link.close()
                return
            }
            let replacedLink: FrameLink?
            let cfg: ConnektConfig
            let shouldStartHotStandbyLan: Bool
            let oldGraceTask: Task<Void, Never>?
            var shouldFailStale = false
            var shouldRequestAck = false
            var shouldTriggerPump = false

            lock.lock()
            pendingLinks.removeValue(forKey: link.linkId)
            guard started else {
                lock.unlock()
                link.close()
                return
            }
            let prevActiveKind = authenticatedLinks.values
                .filter { $0.isOpen }
                .max(by: { $0.kind.priority < $1.kind.priority })?.kind
            let wasInGrace = inGraceWindow
            oldGraceTask = graceTask
            graceTask = nil
            inGraceWindow = false

            if ack.supportsReliableFailover {
                if reliableMode && hasConnectedOnce && !(ack.resumed ?? false) {
                    reliableSession.reset()
                    shouldFailStale = true
                }
                reliableMode = true
                hasConnectedOnce = true
            } else {
                reliableMode = false
            }

            replacedLink = authenticatedLinks[link.kind]
            authenticatedLinks[link.kind] = link
            cfg = config
            shouldStartHotStandbyLan = link.kind == .usbmux
                && cfg.enableLan
                && cfg.lanAutoSwitch == .hotStandby
                && lanLoopTask == nil

            if reliableMode {
                let newActiveKind = authenticatedLinks.values
                    .filter { $0.isOpen }
                    .max(by: { $0.kind.priority < $1.kind.priority })?.kind
                let switchedActive = prevActiveKind != nil && prevActiveKind != newActiveKind
                let remoteRxSeq = ack.lastRxSeq ?? 0
                if wasInGrace || switchedActive {
                    reliableSession.prepareReplay(remoteLastRxSeq: remoteRxSeq)
                    shouldRequestAck = true
                } else {
                    reliableSession.onAck(remoteRxSeq)
                    shouldTriggerPump = true
                }
            }
            lock.unlock()

            oldGraceTask?.cancel()
            if shouldFailStale {
                failInFlightOperations(reason: "Hub session expired; reconnected with fresh session")
            }
            if let replacedLink, replacedLink.linkId != link.linkId {
                replacedLink.close()
            }
            if let urls = ack.lanUrls {
                for url in urls.reversed() {
                    store.promoteLanUrl(url)
                }
            }
            startHeartbeat(for: link, intervalMs: ack.heartbeatIntervalMs)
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
            if let ackSeq = frame.ackSeq(), reliableSession.onAck(ackSeq) > 0 {
                scheduler.triggerPump()
            }

        case .ping:
            scheduler.enqueueBestEffort(Frame(type: .pong), forceHigh: true, explicitLink: link)

        case .pong:
            break

        case .peerList:
            guard let list = try? frame.parseHeader(PeerListHeader.self) else { return }
            let mapped = list.peers.map { $0.toPublic() }
            emitPeers(mapped)

        case .hello:
            break

        case .data, .req, .resp, .streamOpen, .streamChunk, .streamClose:
            let reliable = isReliableModeActive()
            if reliable && frame.hasSeq {
                var shouldRequestAck = false
                var shouldTriggerPump = false
                inboundDispatchLock.lock()
                let (ready, shouldAck) = reliableSession.onInboundFrame(frame)
                if shouldAck {
                    shouldRequestAck = true
                } else if reliableSession.hasPendingAck {
                    shouldTriggerPump = true
                }
                for ordered in ready {
                    dispatchBusinessFrame(link, ordered)
                }
                inboundDispatchLock.unlock()
                if shouldRequestAck {
                    scheduler.requestImmediateAck()
                } else if shouldTriggerPump {
                    scheduler.triggerPump()
                }
            } else {
                dispatchBusinessFrame(link, frame)
            }
        }
    }

    private func dispatchBusinessFrame(_ link: FrameLink, _ frame: Frame) {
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
            let channelListeners: [@Sendable (IncomingMessage) -> Void]
            let globalListeners: [@Sendable (IncomingMessage) -> Void]
            lock.lock()
            channelListeners = Array((messageListeners[ch] ?? [:]).values)
            globalListeners = Array(anyMessageListeners.values)
            lock.unlock()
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
            Task { [weak self] in
                await self?.dispatchIncomingRequest(req, replyLink: link)
            }

        case .resp:
            let box: PendingRequestBox?
            lock.lock()
            box = pendingRequests.removeValue(forKey: frame.reqId)
            lock.unlock()
            guard let box else { return }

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
                    self?.terminateInboundStream(streamId: streamId, channel: ch, code: code, reason: reason)
                }
            )
            lock.lock()
            inboundStreams[sid] = stream
            lock.unlock()

            Task { [weak self] in
                await handler(stream)
                if !stream.isFinished {
                    stream.cancel(reason: "stream handler returned before EOF")
                }
                self?.lock.withLock { _ = self?.inboundStreams.removeValue(forKey: sid) }
            }

        case .streamChunk:
            let inbound: InboundStream?
            lock.lock()
            inbound = inboundStreams[frame.streamId]
            lock.unlock()
            inbound?.pushChunk(frame.payload)

        case .streamClose:
            let sid = frame.streamId
            let hdr = frame.isError ? (try? frame.parseHeader(RouteHeader.self)) : nil
            let errCode = ErrorCode.fromWire(hdr?.errCode)
            let errMsg = hdr?.errMsg ?? "Stream closed with error"

            // Clean EOF (`!isError`) can ONLY close an inbound stream from the Hub/sender.
            if !frame.isError {
                let inbound: InboundStream? = lock.withLock { inboundStreams.removeValue(forKey: sid) }
                inbound?.finish(error: nil)
                return
            }

            // Error close disambiguates direction by stream_id parity (ODD = client outbound,
            // EVEN = hub inbound), with fallback to the opposite table for legacy hubs.
            let preferOutbound = (sid & 1) == 1
            let outbound: OutboundStream?
            let inbound: InboundStream?
            lock.lock()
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

    private func dispatchIncomingRequest(_ req: IncomingRequest, replyLink: FrameLink) async {
        let handler: (@Sendable (IncomingRequest) async throws -> Payload)? = lock.withLock {
            requestHandlers[req.channel]?.1
        }
        let reliable = isReliableModeActive()

        guard let handler else {
            let errHdr = RouteHeader(
                src: peerId,
                dst: req.src,
                ch: req.channel,
                errCode: ErrorCode.noHandler.rawValue,
                errMsg: "No request handler registered for '\(req.channel)'"
            )
            if let f = try? Frame.withJsonHeader(type: .resp, headerObj: errHdr, reqId: req.reqId, flags: ProtocolConstants.flagIsError) {
                if reliable {
                    scheduler.enqueueBestEffort(f, forceHigh: true)
                } else {
                    try? replyLink.sendFrame(f)
                }
            }
            return
        }

        do {
            let replyPayload = try await handler(req)
            let okHdr = RouteHeader(src: peerId, dst: req.src, ch: req.channel)
            let respFrame = try Frame.withJsonHeader(
                type: .resp,
                headerObj: okHdr,
                payload: replyPayload.bytes,
                reqId: req.reqId
            )
            if reliable {
                try await scheduler.enqueueReliable(respFrame)
            } else {
                let targetLink = selectActiveLink() ?? replyLink
                try await scheduler.enqueueReliable(respFrame, explicitLink: targetLink)
            }
        } catch let err as ConnektError {
            let errHdr = RouteHeader(
                src: peerId,
                dst: req.src,
                ch: req.channel,
                errCode: err.code.rawValue,
                errMsg: err.message
            )
            if let f = try? Frame.withJsonHeader(type: .resp, headerObj: errHdr, reqId: req.reqId, flags: ProtocolConstants.flagIsError) {
                if reliable {
                    scheduler.enqueueBestEffort(f, forceHigh: true)
                } else {
                    try? (selectActiveLink() ?? replyLink).sendFrame(f)
                }
            }
        } catch {
            let errHdr = RouteHeader(
                src: peerId,
                dst: req.src,
                ch: req.channel,
                errCode: ErrorCode.handlerError.rawValue,
                errMsg: error.localizedDescription
            )
            if let f = try? Frame.withJsonHeader(type: .resp, headerObj: errHdr, reqId: req.reqId, flags: ProtocolConstants.flagIsError) {
                if reliable {
                    scheduler.enqueueBestEffort(f, forceHigh: true)
                } else {
                    try? (selectActiveLink() ?? replyLink).sendFrame(f)
                }
            }
        }
    }

    // MARK: - LAN Reconnect & Bonjour Discovery

    private func startBonjourBrowser() {
        let browser = BonjourHubBrowser { [weak self] urls in
            guard let self else { return }
            self.lock.lock()
            for url in urls {
                if !self.discoveredLanUrls.contains(url) {
                    self.discoveredLanUrls.insert(url, at: 0)
                }
            }
            self.lock.unlock()
            for url in urls.reversed() {
                self.store.promoteLanUrl(url)
            }
        }
        lock.lock()
        bonjourBrowser = browser
        lock.unlock()
        browser.start()
    }

    private func startLanReconnectLoop() {
        lock.lock()
        if lanLoopTask != nil || !started {
            lock.unlock()
            return
        }
        lanLoopTask = Task { [weak self] in
            await self?.runLanLoop()
        }
        lock.unlock()
    }

    private func runLanLoop() async {
        var backoffMs: UInt64 = 500
        while !Task.isCancelled {
            let (isRunning, lanActive, hasLanLink, maxBackoff) = lock.withLock {
                let hasLink = authenticatedLinks[.lan]?.isOpen == true
                return (started, lanEnabledRuntime, hasLink, UInt64(max(1000, config.maxReconnectDelayMs)))
            }

            guard isRunning, lanActive else { return }

            if hasLanLink {
                backoffMs = 500
                try? await Task.sleep(nanoseconds: 500_000_000)
                continue
            }

            let candidates = collectLanCandidates()
            if candidates.isEmpty {
                try? await Task.sleep(nanoseconds: 600_000_000)
                continue
            }

            var connected = false
            for rawUrl in candidates {
                if Task.isCancelled { return }
                guard let url = URL(string: rawUrl) else { continue }
                if await attemptLanConnection(url: url, rawUrl: rawUrl) {
                    connected = true
                    backoffMs = 500
                    break
                }
            }

            if !connected {
                try? await Task.sleep(nanoseconds: backoffMs * 1_000_000)
                backoffMs = min(backoffMs * 2, maxBackoff)
            }
        }
    }

    private func collectLanCandidates() -> [String] {
        lock.lock()
        let explicit = explicitLanUrl
        let cfgUrl = config.lanServerUrl
        let bonjour = discoveredLanUrls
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
        for u in store.loadLanUrls() { appendUnique(u) }
        return out
    }

    private func attemptLanConnection(url: URL, rawUrl: String) async -> Bool {
        let wsTask = urlSession.webSocketTask(with: url)
        wsTask.maximumMessageSize = ProtocolConstants.maxPayloadLen + 65536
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

        // Wait up to handshakeTimeoutMs for HELLO_ACK on this link.
        let timeoutMs: Int = lock.withLock { max(1000, config.handshakeTimeoutMs) }
        let deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000.0)
        while Date() < deadline && !Task.isCancelled {
            let authed: Bool = lock.withLock { authenticatedLinks[.lan]?.linkId == linkId }
            if authed {
                store.promoteLanUrl(rawUrl)
                return true
            }
            if !link.isOpen {
                return false
            }
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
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

    private func hasActiveOrGraceSession() -> Bool {
        lock.withLock {
            authenticatedLinks.values.contains(where: { $0.isOpen }) || (reliableMode && inGraceWindow)
        }
    }

    private func startReliableWatchdog() {
        let task = Task { [weak self] in
            let tickNs = UInt64(ReliableSession.ackFlushIntervalMs) * 1_000_000
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: tickNs)
                guard !Task.isCancelled, let self else { break }
                let (isRunning, reliable, linkCount, stallLimitMs) = self.lock.withLock {
                    let openCount = self.authenticatedLinks.values.filter { $0.isOpen }.count
                    return (self.started, self.reliableMode, openCount, Double(self.config.ackStallTimeoutMs))
                }
                guard isRunning else { break }
                guard reliable else { continue }
                if linkCount >= 2, let stallMs = self.reliableSession.stallDurationMs(), stallMs >= stallLimitMs {
                    if let wedged = self.selectActiveLink() {
                        self.handleLinkClosed(wedged)
                    }
                    continue
                }
                if linkCount > 0 && self.reliableSession.hasPendingAck {
                    self.scheduler.triggerPump()
                }
            }
        }
        lock.withLock {
            watchdogTask?.cancel()
            watchdogTask = task
        }
    }

    private func startHeartbeat(for link: FrameLink, intervalMs: Int64) {
        let periodNs = UInt64(max(2000, intervalMs)) * 1_000_000
        let task = Task { [weak link] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: periodNs)
                guard !Task.isCancelled, let link, link.isOpen else { break }
                if (try? link.sendFrame(Frame(type: .ping))) == nil {
                    break
                }
            }
        }
        lock.lock()
        heartbeatTasks[link.linkId]?.cancel()
        heartbeatTasks[link.linkId] = task
        lock.unlock()
    }

    private func selectActiveLink() -> FrameLink? {
        lock.lock()
        defer { lock.unlock() }
        return authenticatedLinks.values
            .filter { $0.isOpen }
            .max(by: { $0.kind.priority < $1.kind.priority })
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
        lock.unlock()
        emitState(next)
    }

    private func failInFlightOperations(reason: String) {
        let reqs: [PendingRequestBox]
        let outStreams: [OutboundStream]
        let inStreams: [InboundStream]
        lock.lock()
        reqs = Array(pendingRequests.values)
        pendingRequests.removeAll()
        outStreams = Array(outboundStreams.values)
        outboundStreams.removeAll()
        inStreams = Array(inboundStreams.values)
        inboundStreams.removeAll()
        lock.unlock()

        let err = ConnektError(.peerOffline, reason)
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

    private func emitState(_ next: ConnectionState) {
        let listeners: [@Sendable (ConnectionState) -> Void]
        lock.lock()
        if currentState == next {
            lock.unlock()
            return
        }
        currentState = next
        listeners = Array(stateListeners.values)
        lock.unlock()
        for l in listeners { l(next) }
    }

    private func emitPeers(_ next: [PeerInfo]) {
        let listeners: [@Sendable ([PeerInfo]) -> Void]
        lock.lock()
        currentPeers = next
        listeners = Array(peersListeners.values)
        lock.unlock()
        for l in listeners { l(next) }
    }

    private func buildHelloHeader(transport: TransportKind, config: ConnektConfig) -> HelloHeader {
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
        let sessionId = lock.withLock { currentSessionId }
        return HelloHeader(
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
            lastRxSeq: reliableSession.lastContiguousSeq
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
