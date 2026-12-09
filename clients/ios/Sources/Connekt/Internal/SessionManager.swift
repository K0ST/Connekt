import Foundation
import CryptoKit

/// Thread-safe multi-link session engine powering `ConnektClient`.
///
/// Encapsulates USB loopback (`usbmuxd`), LAN WebSocket, Bonjour discovery, hot-standby failover,
/// `HELLO`/`HELLO_ACK` handshakes, heartbeats, DATA routing, RPC timeouts, and 0-RTT streams.
internal final class SessionManager: @unchecked Sendable {
    let peerId: String
    private let deviceId: String

    private let lock = NSLock()
    private let messageQueue = DispatchQueue(label: "dev.connekt.message-callbacks")
    private let messageBudget = MessageCallbackBudget()
    private var config: ConnektConfig
    private var store: EndpointIdentityStore
    private let ephemeralIdentity: Bool
    private let peerLease: ClientPeerLease?
    private var pairings: PairingStore
    private var discoveredPairings: [String: String] = [:]
    private var pairedSessionHubId: String?

    private var lastAckProbe: (linkId: UInt64, domain: UInt32, seq: UInt64, sentAt: TimeInterval)?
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
        let enrollmentKey: P256.Signing.PrivateKey?
        var challengedHub: String?
        var forgottenHubs: Set<String> = []
        let secondary: Bool
        let endpoint: String?
    }

    // Keep admission order among equal priorities. A reconnect replaces its own slot
    // in place, while joining a vacant slot puts it behind any surviving sibling.
    private struct AcceptedLink {
        let link: FrameLink
        let secondary: Bool
        let endpoint: String?
    }

    private var pendingLinks: [UInt64: FrameLink] = [:]
    private var pendingHandshakes: [UInt64: PendingHandshake] = [:]
    private var authenticatedLinks: [AcceptedLink] = []
    private var supportsParallelLinks = false
    // Bound to a single reliable session, including the interval with no live links.
    private var negotiatedPolicy: ConnectionPolicy?
    private var connectionReason = "disconnected"

    private func permitsLocked(_ kind: TransportKind) -> Bool {
        (negotiatedPolicy ?? config.wireConnectionPolicy)?.allows(kind) ?? true
    }
    // A link waits for HELLO_ACK first, then checks read activity and sends heartbeats.
    private var linkTasks: [UInt64: Task<Void, Never>] = [:]
    private var lastRead: [UInt64: UInt64] = [:]

    internal let reliableSession: ReliableSession
    internal let multipathState: MultipathReliableState
    internal let linkProfiler = LinkProfiler()
    private var linkWriters: [UInt64: MultipathLinkWriter] = [:]
    private let pingOriginUptime: TimeInterval = ProcessInfo.processInfo.systemUptime
    private var lastPeriodicMultipathAckFlush: TimeInterval = 0
    private var deferredMultipathReplay: [UInt32: Frame] = [:]
    private let inboundDispatchLock = NSLock()
    private var currentSessionId: String = ""
    private var currentHubId: String? = nil
    private var reliableMode = false
    private var multipathMode = false
    private var hasConnectedOnce = false
    private var observedInitialSessionStart = false
    private var inGraceWindow = false
    private var graceTask: Task<Void, Never>?
    private var watchdogTask: Task<Void, Never>?

    private var usbServer: UsbLoopbackServer?
    private var bonjourBrowser: BonjourHubBrowser?
    private var lanLoopTask: Task<Void, Never>?
    private var secondaryLanTask: Task<Void, Never>?
    private var secondaryLanUrl: String?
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
    // File attempts can wait for a stream or a receipt with no active RPC.
    // Keep their lifetime tied to the same generation as in-flight requests.
    private var fileInboxes: [String: FileInbox] = [:]
    private var incomingRequests: [UInt64: Task<Void, Never>] = [:]
    private var outboundStreams: [UInt32: OutboundStream] = [:]
    private static let maxActiveStreams = 64
    private var inboundHandlers: [UInt32: (stream: InboundStream, task: Task<Void, Never>)] = [:]
    private var inboundStreams: [UInt32: InboundStream] = [:]

    private var messageListeners: [String: [UInt64: @Sendable (IncomingMessage) -> Void]] = [:]
    private var anyMessageListeners: [UInt64: @Sendable (IncomingMessage) -> Void] = [:]
    private var requestHandlers: [String: (UInt64, @Sendable (IncomingRequest) async throws -> Payload)] = [:]
    private var streamHandlers: [String: (UInt64, @Sendable (InboundStream) async -> Void)] = [:]
    private var stateStreams: [UInt64: AsyncStream<ConnectionState>.Continuation] = [:]
    private var connectionStreams: [UInt64: AsyncStream<ConnectionInfo>.Continuation] = [:]
    private var peerStreams: [UInt64: AsyncStream<[PeerInfo]>.Continuation] = [:]
    private var stateListeners: [UInt64: @Sendable (ConnectionState) -> Void] = [:]
    private var connectionListeners: [UInt64: @Sendable (ConnectionInfo) -> Void] = [:]
    private var lastEmittedConnectionKey: String?
    private var observerNotifications: [@Sendable () -> Void] = []
    private var notifyingObservers = false

    /// Called with the session lock held. One caller drains callbacks outside the lock, in snapshot order.
    private func queueObserverNotification(_ action: @escaping @Sendable () -> Void) -> Bool {
        observerNotifications.append(action)
        guard !notifyingObservers else { return false }
        notifyingObservers = true
        return true
    }

    private func drainObserverNotifications() {
        while true {
            let batch: [@Sendable () -> Void] = lock.withLock {
                let batch = observerNotifications
                observerNotifications.removeAll()
                if batch.isEmpty { notifyingObservers = false }
                return batch
            }
            guard !batch.isEmpty else { return }
            for notify in batch { notify() }
        }
    }
    private var peersListeners: [UInt64: @Sendable ([PeerInfo]) -> Void] = [:]

    init(config: ConnektConfig, ephemeralIdentity: Bool = false, peerId: String? = nil, peerLease: ClientPeerLease? = nil) {
        self.peerLease = peerLease
        self.config = config
        self.ephemeralIdentity = ephemeralIdentity
        self.store = EndpointIdentityStore(
            persistUrls: config.advanced.rememberLastLanUrl && !ephemeralIdentity,
            appId: config.appId
        )
        if ephemeralIdentity {
            let rand = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()
            self.peerId = "ios:\(rand)"
            self.deviceId = String(rand)
        } else {
            self.peerId = peerLease?.peerId ?? peerId ?? store.loadOrCreatePeerId()
            self.deviceId = store.loadOrCreateDeviceId()
        }
        self.pairings = PairingStore(appId: config.appId, peerId: self.peerId, ephemeral: ephemeralIdentity)
        let sessionCfg = URLSessionConfiguration.ephemeral
        sessionCfg.timeoutIntervalForRequest = 10
        sessionCfg.urlCredentialStorage = nil
        sessionCfg.httpCookieStorage = nil
        self.urlSession = URLSession(configuration: sessionCfg, delegate: ExplicitEndpointDelegate(), delegateQueue: nil)
        self.reliableSession = ReliableSession(
            maxReplayBytes: config.advanced.replayMaxBytes,
            maxReorderBufferBytes: config.advanced.maxReorderBufferBytes
        )
        self.multipathState = MultipathReliableState(
            maxReplayBytes: config.advanced.replayMaxBytes,
            maxReorderBytes: config.advanced.maxReorderBufferBytes
        )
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
            isMultipathMode: { [weak self] in
                self?.isMultipathModeActive() ?? false
            },
            canSendMultipath: { [weak self] frame, highPriority in
                guard let self else { return true }
                return self.multipathState.canSend(
                    frame,
                    highPriority: highPriority,
                    activeLinks: self.linkProfiler.activeLinkCount
                )
            },
            drainMultipathControl: { [weak self] in
                self?.drainMultipathControl() ?? []
            },
            dispatchMultipathEntry: { [weak self] frame, epoch, explicitLink in
                self?.dispatchMultipathEntry(frame: frame, expectedEpoch: epoch, explicitLink: explicitLink)
                    ?? .offline("ConnektClient released")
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
        for stream in connectionStreams.values { stream.finish() }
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

    private func connectionSnapshotLocked() -> ConnectionInfo {
        let openLinks = authenticatedLinks.filter { $0.link.isOpen }
        let names = openLinks.map { $0.link.kind.wireName }
        let blocked = [("usb", TransportKind.usbmux), ("lan", TransportKind.lan)]
            .compactMap { permitsLocked($0.1) ? nil : $0.0 }
        let prefer = negotiatedPolicy?.prefer ?? []
        let pathInfos: [PathInfo]
        if multipathMode {
            let profiled = linkProfiler.pathInfos(prefer: prefer)
            pathInfos = profiled.isEmpty
                ? openLinks.map { PathInfo(transport: $0.link.kind.wireName, group: $0.link.resourceGroup, healthy: true) }
                : profiled
        } else {
            pathInfos = openLinks.map { PathInfo(transport: $0.link.kind.wireName, group: $0.link.resourceGroup, healthy: true) }
        }
        return ConnectionInfo(
            status: names.isEmpty ? (inGraceWindow ? "recovering" : "disconnected") : "connected",
            active: names.first,
            standby: Array(names.dropFirst()),
            blocked: blocked,
            reason: connectionReason,
            paths: pathInfos
        )
    }

    var connection: ConnectionInfo {
        lock.withLock { connectionSnapshotLocked() }
    }

    func requiresPolicyRestart(_ next: ConnektConfig) -> Bool {
        lock.withLock {
            started && (config.transports != next.transports
                || config.pairing != next.pairing
                || config.lan != next.lan
                || config.advanced.usbPortRange != next.advanced.usbPortRange
                || config.advanced.enableLanDiscovery != next.advanced.enableLanDiscovery
                || next.validationError != nil)
        }
    }

    var peers: [PeerInfo] {
        lock.lock()
        defer { lock.unlock() }
        return currentPeers
    }

    #if DEBUG
    var boundUsbPort: UInt16? {
        lock.lock()
        let srv = usbServer
        lock.unlock()
        return srv?.boundPort
    }
    #endif

    func updateConfig(_ newConfig: ConnektConfig) {
        // Never apply a different product's config to an authenticated session.
        if lock.withLock({ started && !appIdsMatch(config.appId, newConfig.appId) }) {
            stop()
        }
        lock.lock()
        if !appIdsMatch(config.appId, newConfig.appId) {
            pairings = PairingStore(appId: newConfig.appId, peerId: peerId, ephemeral: ephemeralIdentity)
            discoveredPairings.removeAll()
        }
        if !appIdsMatch(config.appId, newConfig.appId) || config.advanced.rememberLastLanUrl != newConfig.advanced.rememberLastLanUrl {
            store = EndpointIdentityStore(
                persistUrls: newConfig.advanced.rememberLastLanUrl && !ephemeralIdentity,
                appId: newConfig.appId
            )
            discoveredLanUrls.removeAll()
            explicitLanUrl = nil
        }
        config = newConfig
        lock.unlock()
        reliableSession.updateMaxReplayBytes(newConfig.advanced.replayMaxBytes)
        reliableSession.updateMaxReorderBufferBytes(newConfig.advanced.maxReorderBufferBytes)
        multipathState.updateMaxReplayBytes(newConfig.advanced.replayMaxBytes)
        multipathState.updateMaxReorderBytes(newConfig.advanced.maxReorderBufferBytes)
    }

    #if DEBUG
    internal var currentSessionIdSnapshot: String {
        lock.withLock { currentSessionId }
    }
    #endif

    var fileGeneration: UInt64 { lock.withLock { scheduler.currentSessionEpoch } }
    var isMultipathNegotiated: Bool { lock.withLock { multipathMode } }
    var maxTransferBytesPerSec: Int64 { lock.withLock { max(0, config.advanced.maxTransferBytesPerSec) } }

    func healthyPathGroups() -> [String] {
        let (isMultipath, prefer, fallbackGroups): (Bool, [String], [String]) = lock.withLock {
            let prefer = negotiatedPolicy?.prefer ?? config.wireConnectionPolicy?.prefer ?? []
            var fallback: [String] = []
            for binding in authenticatedLinks where binding.link.isOpen {
                let g = binding.link.resourceGroup
                if !fallback.contains(g) {
                    fallback.append(g)
                }
            }
            return (multipathMode, prefer, fallback)
        }
        guard isMultipath else {
            return fallbackGroups
        }
        let paths = linkProfiler.pathInfos(prefer: prefer)
        var groups: [String] = []
        for p in paths where p.healthy && !groups.contains(p.group) {
            groups.append(p.group)
        }
        return groups.isEmpty ? fallbackGroups : groups
    }

    func fileStreamAcknowledgedSequence(_ streamId: UInt32, generation: UInt64) throws -> UInt64 {
        try lock.withLock {
            guard scheduler.currentSessionEpoch == generation else {
                throw ConnektError(.peerOffline, "File session changed")
            }
            return multipathState.streamAcknowledgedSequence(streamId)
        }
    }

    func groupInflightBytes(_ group: String) -> UInt64 {
        guard isMultipathNegotiated else { return 0 }
        let queued = linkProfiler.groupQueuedBytes(group)
        let ids = linkProfiler.groupLinkIds(group)
        let unacked = multipathState.linkUnackedBytes(ids)
        return max(queued, unacked)
    }

    func registerFileInbox(_ inbox: FileInbox, channel: String) -> Subscription {
        let previous = lock.withLock { fileInboxes.updateValue(inbox, forKey: channel) }
        if let previous { Task { await previous.shutdown() } }
        return Subscription { [weak self] in
            if let self {
                self.lock.withLock {
                    if self.fileInboxes[channel] === inbox { self.fileInboxes[channel] = nil }
                }
            }
            Task { await inbox.shutdown() }
        }
    }

    #if DEBUG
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
    #endif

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
        if let validationError = config.validationError {
            connectionReason = "INVALID_CONNECTION_POLICY"
            let logger = config.advanced.logger
            lock.unlock()
            logger.error("Invalid ConnektConfig: \(validationError)", error: nil)
            recomputeConnectionState()
            return
        }
        started = true
        connectionReason = "connecting"
        negotiatedPolicy = nil
        pairedSessionHubId = nil
        cfg = config
        currentSessionId = Self.generateSessionId()
        currentHubId = nil
        supportsParallelLinks = false
        reliableMode = false
        multipathMode = false
        hasConnectedOnce = false
        observedInitialSessionStart = false
        inGraceWindow = false
        pendingHandshakes.removeAll()
        graceTask?.cancel()
        graceTask = nil
        watchdogTask?.cancel()
        watchdogTask = nil
        reliableSession.reset()
        multipathState.reset()
        stopAllLinkWritersLocked()
        deferredMultipathReplay.removeAll()
        lastPeriodicMultipathAckFlush = 0
        lanEnabledRuntime = cfg.allowLan
        manualLanConnection = false
        explicitLanUrl = nil
        scheduler.start()
        let hasPairings = cfg.allowLan && !pairings.all().isEmpty
        let canUseOpenLan = cfg.allowLan && !cfg.pairingRequired
        let startingSession = currentSessionId
        lock.unlock()

        recomputeConnectionState()

        if cfg.allowUsb {
            let srv = UsbLoopbackServer(
                portRange: cfg.effectiveUsbPortRange,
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

        if cfg.allowLan {
            if (hasPairings || canUseOpenLan) && cfg.advanced.enableLanDiscovery && cfg.explicitLanUrl == nil {
                startBonjourBrowser(appId: cfg.appId, pairingRequired: cfg.pairingRequired, session: startingSession)
            }
            if hasPairings || canUseOpenLan || cfg.explicitLanUrl != nil {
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
        negotiatedPolicy = nil
        connectionReason = "disconnected"
        currentHubId = nil
        supportsParallelLinks = false
        reliableMode = false
        multipathMode = false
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
        discoveredPairings.removeAll()
        oldLanTask = lanLoopTask
        lanLoopTask = nil
        stopSecondaryLoopLocked()
        linksToClose = Array(pendingLinks.values) + authenticatedLinks.map(\.link)
        pendingLinks.removeAll()
        pendingHandshakes.removeAll()
        authenticatedLinks.removeAll()
        hbTasks = Array(linkTasks.values)
        linkTasks.removeAll()
        lastRead.removeAll()
        reliableSession.reset()
        multipathState.reset()
        stopAllLinkWritersLocked()
        deferredMultipathReplay.removeAll()
        lastPeriodicMultipathAckFlush = 0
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
        guard permitsLocked(.lan) else {
            connectionReason = "TRANSPORT_NOT_ALLOWED"
            lock.unlock()
            return
        }
        guard !isDuplicateLanEndpointLocked(trimmed) else {
            lock.unlock()
            return
        }
        explicitLanUrl = trimmed
        lanEnabledRuntime = true
        manualLanConnection = true
        // Keep a healthy link until the candidate has proved it belongs to this app.
        oldPendingLinks = pendingLinks.values.filter {
            $0.kind == .lan && pendingHandshakes[$0.linkId]?.secondary == false
        }
        replacingLan = lanLinkLocked(secondary: false)?.isOpen == true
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
        stopSecondaryLoopLocked()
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

    func pairedHubIds() -> [String] { lock.withLock { pairings.all().map(\.hubId).sorted() } }

    internal struct WirelessPairingContext {
        let config: ConnektConfig
        let peerId: String
        let deviceId: String
        let packageName: String
        let appName: String
        let processName: String
        let platform: String
        let model: String
        let pairings: PairingStore
    }

    internal func wirelessPairingContext() -> WirelessPairingContext {
        let (cfg, storeRef) = lock.withLock { (config, pairings) }
        let bundleId = Bundle.main.bundleIdentifier ?? "dev.mobra.connekt.ios"
        let displayName = cfg.appName
            ?? (Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String)
            ?? (Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String)
            ?? ProcessInfo.processInfo.processName
        #if os(iOS)
        let platformName = "ios"
        let modelName = hardwareModelIdentifier()
        #else
        let platformName = "ios"
        let modelName = "macOS-SwiftTest"
        #endif
        return WirelessPairingContext(
            config: cfg,
            peerId: peerId,
            deviceId: deviceId,
            packageName: bundleId,
            appName: displayName,
            processName: ProcessInfo.processInfo.processName,
            platform: platformName,
            model: modelName,
            pairings: storeRef
        )
    }

    internal func notifyWirelessPaired(_ pairing: HubPairing) {
        let action: (shouldStartBrowser: Bool, shouldStartLan: Bool, appId: String?, pairingReq: Bool, session: String, oldTask: Task<Void, Never>?) = lock.withLock {
            let stored = config.advanced.rememberLastLanUrl
                ? pairing
                : HubPairing(hubId: pairing.hubId, tlsSHA256: pairing.tlsSHA256, token: pairing.token, urls: [])
            _ = pairings.save(stored)
            for url in pairing.urls.prefix(16) {
                discoveredPairings[url] = pairing.hubId
                if !discoveredLanUrls.contains(url) {
                    discoveredLanUrls.insert(url, at: 0)
                }
                if config.advanced.rememberLastLanUrl {
                    store.promoteLanUrl(url)
                }
            }
            let startBrowser = started && lanEnabledRuntime && config.advanced.enableLanDiscovery
                && config.explicitLanUrl == nil && bonjourBrowser == nil
            let hasLan = lanLinkLocked(secondary: false) != nil
            let oldTask: Task<Void, Never>? = (!hasLan && started && lanEnabledRuntime) ? lanLoopTask : nil
            if oldTask != nil { lanLoopTask = nil }
            let startLan = !hasLan && started && lanEnabledRuntime
            return (startBrowser, startLan, config.appId, config.pairingRequired, currentSessionId, oldTask)
        }
        action.oldTask?.cancel()
        if action.shouldStartBrowser {
            startBonjourBrowser(appId: action.appId, pairingRequired: action.pairingReq, session: action.session)
        }
        if action.shouldStartLan {
            startLanReconnectLoop(replacingWith: pairing.urls.first)
        }
    }

    func forgetHub(_ id: String) -> Bool {
        lock.lock()
        guard pairings.forget(id) else { lock.unlock(); return false }
        let links = lanLinksLocked().filter { ($0 as? WebSocketFrameLink)?.pairing?.hubId == id }
        for linkId in Array(pendingHandshakes.keys) where pendingHandshakes[linkId]?.enrollmentKey != nil {
            pendingHandshakes[linkId]?.forgottenHubs.insert(id)
        }
        let removedUrls = discoveredPairings.filter { $0.value == id }.map(\.key)
        discoveredPairings = discoveredPairings.filter { $0.value != id }
        discoveredLanUrls.removeAll { removedUrls.contains($0) }
        let oldBrowser = (config.pairingRequired && pairings.all().isEmpty) ? bonjourBrowser : nil
        if oldBrowser != nil { bonjourBrowser = nil }
        if pairedSessionHubId == id { pairedSessionHubId = nil }
        lock.unlock()
        oldBrowser?.stop()
        for link in links { handleLinkClosed(link) }
        return true
    }

    private func lanLinkLocked(secondary: Bool) -> FrameLink? {
        authenticatedLinks.first { $0.link.kind == .lan && $0.secondary == secondary }?.link
    }

    private func lanLinksLocked() -> [FrameLink] {
        pendingLinks.values.filter { $0.kind == .lan } +
            authenticatedLinks.compactMap { $0.link.kind == .lan ? $0.link : nil }
    }

    // URLs are only compared locally. Do not send an address (or its credentials)
    // in the HELLO or promote a session-only secondary URL into the primary cache.
    private static func endpointKey(_ raw: String) -> String? {
        guard var parts = URLComponents(string: raw), let scheme = parts.scheme?.lowercased(),
              scheme == "ws" || scheme == "wss", let host = parts.host, !host.isEmpty else { return nil }
        parts.scheme = scheme
        parts.host = host.lowercased()
        if (scheme == "ws" && parts.port == 80) || (scheme == "wss" && parts.port == 443) {
            parts.port = nil
        }
        if parts.path.isEmpty { parts.path = "/" }
        parts.fragment = nil
        return parts.url?.standardized.absoluteString
    }

    private func isDuplicateLanEndpointLocked(_ raw: String) -> Bool {
        guard let key = Self.endpointKey(raw) else { return true }
        return authenticatedLinks.contains { $0.endpoint == key && $0.link.isOpen }
            || pendingHandshakes.values.contains { $0.endpoint == key }
            || secondaryLanUrl.flatMap(Self.endpointKey) == key
    }

    var isSecondaryLanConnected: Bool {
        lock.withLock { lanLinkLocked(secondary: true)?.isOpen == true }
    }

    func connectSecondaryLan(_ raw: String) -> Bool {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), url.user == nil, url.password == nil, url.fragment == nil,
              url.port.map({ (1...65535).contains($0) }) ?? true,
              let key = Self.endpointKey(trimmed) else { return false }
        lock.lock()
        guard permitsLocked(.lan) else {
            connectionReason = "TRANSPORT_NOT_ALLOWED"
            lock.unlock()
            return false
        }
        if let existing = secondaryLanUrl {
            lock.unlock()
            return Self.endpointKey(existing) == key
        }
        guard started, reliableMode, supportsParallelLinks, currentHubId != nil,
              lanLinkLocked(secondary: false)?.isOpen == true, !isDuplicateLanEndpointLocked(trimmed) else {
            lock.unlock()
            return false
        }
        secondaryLanUrl = trimmed
        let maxDelay = UInt64(max(1_000, config.advanced.maxReconnectDelayMs))
        secondaryLanTask = Task { [weak self] in
            var backoff: UInt64 = 500
            while !Task.isCancelled {
                guard let connected = self?.secondaryReady(at: trimmed) else { return }
                if connected {
                    backoff = 500
                } else if await self?.attemptLanConnection(url: url, rawUrl: trimmed, secondary: true) == true {
                    backoff = 500
                } else {
                    backoff = min(backoff * 2, maxDelay)
                }
                try? await Task.sleep(nanoseconds: Self.nanoseconds(backoff))
            }
        }
        lock.unlock()
        return true
    }

    private func secondaryReady(at url: String) -> Bool? {
        lock.withLock {
            guard started, supportsParallelLinks, secondaryLanUrl == url else { return nil }
            return authenticatedLinks.contains {
                $0.secondary && $0.link.isOpen && $0.endpoint == Self.endpointKey(url)
            }
        }
    }

    private func stopSecondaryLoopLocked() {
        secondaryLanTask?.cancel()
        secondaryLanTask = nil
        secondaryLanUrl = nil
    }

    func disconnectSecondaryLan() {
        let links: [FrameLink] = lock.withLock {
            stopSecondaryLoopLocked()
            var found = pendingLinks.values.filter { pendingHandshakes[$0.linkId]?.secondary == true }
            if let link = lanLinkLocked(secondary: true) { found.append(link) }
            return found
        }
        for link in links { handleLinkClosed(link) }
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
            (timeoutMs ?? config.requestTimeoutMs, allocReqIdLocked())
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

        guard let admitted = withSession(epoch, {
            guard outboundStreams.count + inboundHandlers.count < Self.maxActiveStreams else { return false }
            if let group = meta["_mp_group"], !group.isEmpty { linkProfiler.pinStreamGroup(streamId, group: group) }
            outboundStreams[streamId] = stream
            return true
        }) else { throw ConnektError(.peerOffline, "Hub session changed") }
        guard admitted else { throw ConnektError(.queueFull, "Too many active streams") }
        do {
            try await scheduler.enqueueReliable(openFrame, forceBulk: true, expectedEpoch: epoch)
            return stream
        } catch {
            lock.withLock {
                if outboundStreams[streamId] === stream {
                    outboundStreams.removeValue(forKey: streamId)
                    linkProfiler.removeStream(streamId)
                }
            }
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

    var connectionStream: AsyncStream<ConnectionInfo> {
        AsyncStream { continuation in
            let id = lock.withLock {
                let wasEmpty = connectionListeners.isEmpty && connectionStreams.isEmpty
                let id = nextListenerId
                nextListenerId += 1
                connectionStreams[id] = continuation
                let initial = connectionSnapshotLocked()
                if wasEmpty {
                    lastEmittedConnectionKey = Self.connectionKey(initial)
                }
                continuation.yield(initial)
                return id
            }
            continuation.onTermination = { [weak self] _ in
                guard let self else { return }
                self.lock.withLock {
                    _ = self.connectionStreams.removeValue(forKey: id)
                    if self.connectionListeners.isEmpty && self.connectionStreams.isEmpty {
                        self.lastEmittedConnectionKey = nil
                    }
                }
            }
        }
    }

    var peersStream: AsyncStream<[PeerInfo]> { makePeersStream(buffering: .unbounded) }
    var latestPeersStream: AsyncStream<[PeerInfo]> { makePeersStream(buffering: .bufferingNewest(1)) }

    private func makePeersStream(buffering: AsyncStream<[PeerInfo]>.Continuation.BufferingPolicy) -> AsyncStream<[PeerInfo]> {
        AsyncStream(bufferingPolicy: buffering) { continuation in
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

    func onConnectionChanged(listener: @escaping @Sendable (ConnectionInfo) -> Void) -> Subscription {
        let initial: ConnectionInfo
        lock.lock()
        let wasEmpty = connectionListeners.isEmpty && connectionStreams.isEmpty
        let id = nextListenerId
        nextListenerId += 1
        connectionListeners[id] = listener
        initial = connectionSnapshotLocked()
        if wasEmpty {
            lastEmittedConnectionKey = Self.connectionKey(initial)
        }
        let drain = queueObserverNotification { listener(initial) }
        lock.unlock()
        if drain { drainObserverNotifications() }
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.connectionListeners.removeValue(forKey: id)
            if self.connectionListeners.isEmpty && self.connectionStreams.isEmpty {
                self.lastEmittedConnectionKey = nil
            }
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

    private var allowsCustomLinkLocked: Bool {
        started && !config.pairingRequired && pairedSessionHubId == nil &&
            config.wireConnectionPolicy == nil && negotiatedPolicy == nil
    }

    func attachTransport(_ connection: any ConnektFrameConnection, name: String, group: String) throws -> Subscription {
        guard CustomFrameLink.validIdentifier(name), CustomFrameLink.validIdentifier(group) else {
            throw ConnektError(.invalidRequest, "Invalid or reserved transport name or physical group")
        }
        guard lock.withLock({ allowsCustomLinkLocked }) else {
            throw ConnektError(
                .invalidRequest,
                "A custom transport requires a started, unpaired session with config.pairing = PairingConfig(mode: .optional) and config.transports == nil"
            )
        }
        let link = CustomFrameLink(id: allocLinkId(), name: name, group: group, connection: connection) {
            [weak self] link in self?.handleLinkClosed(link)
        }
        do { try link.start { [weak self] link, frame in self?.handleFrame(link, frame) } }
        catch { link.close(); throw error }
        handleLinkOpened(link)
        guard link.isOpen else { throw ConnektError(.peerOffline, "Custom connection closed during startup") }
        return Subscription { link.close() }
    }

    internal func handleLinkOpened(_ link: FrameLink, secondary: Bool = false, lanUrl: String? = nil) {
        let cfg: ConnektConfig
        let handshakeSessionId: String
        let handshakeLastRxSeq: UInt64
        let handshakeStreamRxSeqs: [String: UInt64]
        lock.lock()
        guard started, !(link.kind == .lan && Task.isCancelled) else {
            lock.unlock()
            link.close()
            return
        }
        guard permitsLocked(link.kind), !(link is CustomFrameLink) || allowsCustomLinkLocked else {
            connectionReason = "TRANSPORT_NOT_ALLOWED"
            lock.unlock()
            link.close()
            return
        }
        let pairing = (link as? WebSocketFrameLink)?.pairing
        if link is WebSocketFrameLink, pairing == nil, config.pairingRequired, !pairings.all().isEmpty {
            lock.unlock()
            link.close()
            return
        }
        if let pairing, !lanEnabledRuntime || !pairings.all().contains(pairing)
            || (hasActiveOrGraceSessionLocked && pairedSessionHubId != nil && pairedSessionHubId != pairing.hubId) {
            lock.unlock()
            link.close()
            return
        }
        let joinHubId = secondary ? currentHubId : nil
        let endpoint = lanUrl.flatMap(Self.endpointKey)
        if secondary && (link.kind != .lan || !reliableMode || !supportsParallelLinks || joinHubId == nil ||
            (lanUrl != nil && secondaryLanUrl != lanUrl) ||
            (secondaryLanUrl == nil && lanLinkLocked(secondary: false)?.isOpen != true)) {
            lock.unlock()
            link.close()
            return
        }
        if let endpoint, authenticatedLinks.contains(where: { $0.link.isOpen && $0.endpoint == endpoint })
            || pendingHandshakes.values.contains(where: { $0.endpoint == endpoint })
            || (!secondary && secondaryLanUrl.flatMap(Self.endpointKey) == endpoint) {
            lock.unlock()
            link.close()
            return
        }
        let allowUsbPairing = config.allowLan && config.pairingMethods.contains(.usb)
        let enrollmentKey = link is TcpFrameLink
            ? pairings.signingKey(createIfMissing: allowUsbPairing) : nil
        pendingLinks[link.linkId] = link
        handshakeSessionId = currentSessionId
        handshakeLastRxSeq = multipathMode ? multipathState.lane0RxSeq : reliableSession.lastContiguousSeq
        handshakeStreamRxSeqs = multipathMode ? multipathState.streamRxSeqsWire : [:]
        pendingHandshakes[link.linkId] = PendingHandshake(
            sessionId: handshakeSessionId,
            epoch: scheduler.currentSessionEpoch,
            startedAfterConnect: hasConnectedOnce,
            enrollmentKey: enrollmentKey,
            secondary: secondary,
            endpoint: endpoint
        )
        cfg = config
        let timeout = Self.nanoseconds(cfg.advanced.handshakeTimeoutMs)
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
            lastRxSeq: handshakeLastRxSeq,
            streamRxSeqs: handshakeStreamRxSeqs,
            joinHubId: joinHubId,
            pairingPublicKey: enrollmentKey?.enrollmentPublicKey,
            pairingToken: pairing?.token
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
        var shouldRequestAck = false
        var shouldTriggerPump = false
        let oldGrace: Task<Void, Never>?

        lock.lock()
        if pendingLinks[link.linkId] === link {
            pendingLinks.removeValue(forKey: link.linkId)
            pendingHandshakes.removeValue(forKey: link.linkId)
        }
        // The failed socket may already report isOpen == false. Its position before
        // removal tells us whether unacknowledged traffic needs to move to a sibling.
        let index = authenticatedLinks.firstIndex { $0.link === link }
        let wasAuthenticated = index != nil
        let wasActiveLink = index == 0
        if let index { authenticatedLinks.remove(at: index) }
        stopLinkWriterLocked(link.linkId)
        if wasActiveLink {
            connectionReason = authenticatedLinks.isEmpty ? "all_links_lost" : "active_lost"
        }
        hbTask = linkTasks.removeValue(forKey: link.linkId)
        lastRead.removeValue(forKey: link.linkId)

        var graceToCancel: Task<Void, Never>? = nil
        if wasAuthenticated && reliableMode {
            if !authenticatedLinks.isEmpty {
                if multipathMode {
                    let _ = multipathState.prepareReplaysForEvictedLink(link.linkId)
                    // Always re-send cumulative ACKs for every open domain on surviving link(s)
                    // so any ACK that was in flight on the lost link recovers immediately.
                    multipathState.queueAllImmediateAcks()
                    shouldTriggerPump = true
                } else if wasActiveLink {
                    reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                    shouldRequestAck = true
                }
            } else if started && config.advanced.sessionResumeTimeoutMs > 0 {
                inGraceWindow = true
                if multipathMode {
                    multipathState.prepareReplaysForEvictedLink(link.linkId)
                } else {
                    reliableSession.prepareReplay(remoteLastRxSeq: reliableSession.ackedSeq)
                }
                graceToCancel = graceTask
                let timeoutNs = Self.nanoseconds(config.advanced.sessionResumeTimeoutMs)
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
                        self.negotiatedPolicy = nil
                        self.connectionReason = "session_expired"
                        self.supportsParallelLinks = false
                        self.multipathMode = false
                        self.stopSecondaryLoopLocked()
                        self.currentSessionId = Self.generateSessionId()
                        self.reliableSession.reset()
                        self.multipathState.reset()
                        self.stopAllLinkWritersLocked()
                        self.deferredMultipathReplay.removeAll()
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
                negotiatedPolicy = nil
                supportsParallelLinks = false
                multipathMode = false
                stopSecondaryLoopLocked()
                currentSessionId = Self.generateSessionId()
                reliableSession.reset()
                multipathState.reset()
                stopAllLinkWritersLocked()
                deferredMultipathReplay.removeAll()
                failInFlightFn = detachInFlightOperationsLocked(reason: reason)
                failScheduledFn = scheduler.detachPendingEntriesForFailure(reason: reason)
            }
        } else if !reliableMode && wasAuthenticated && authenticatedLinks.isEmpty {
            let reason = "All transport links disconnected"
            currentHubId = nil
            negotiatedPolicy = nil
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
    }

    @discardableResult
    private func recordActivityLocked(_ link: FrameLink) -> Bool {
        guard started, authenticatedLinks.contains(where: { $0.link === link }), link.isOpen else { return false }
        lastRead[link.linkId] = DispatchTime.now().uptimeNanoseconds
        return true
    }

    // Validate before accepting ACK cursors, updating hints, or touching the live session.
    private func policyFailureLocked(_ ack: HelloAckHeader, kind: TransportKind, fresh: Bool) -> String? {
        if let code = ack.connectionError {
            switch code {
            case "NO_COMMON_TRANSPORT", "TRANSPORT_NOT_ALLOWED", "USB_NOT_VERIFIED",
                 "INVALID_CONNECTION_POLICY", "POLICY_MISMATCH", "PAIRING_REQUIRED", "TLS_REQUIRED":
                return code
            default: return "INVALID_CONNECTION_POLICY"
            }
        }
        if hasConnectedOnce && !fresh && ack.connection != negotiatedPolicy { return "POLICY_MISMATCH" }
        guard let accepted = ack.connection else {
            return config.wireConnectionPolicy == nil ? nil : "POLICY_MISMATCH"
        }
        guard ack.supportsReliableFailover, ack.caps?.contains(ProtocolConstants.capConnectionPolicy) == true,
              !ack.hubId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return "POLICY_MISMATCH" }
        if let requested = config.wireConnectionPolicy, !Set(accepted.allow).isSubset(of: requested.allow) {
            return "POLICY_MISMATCH"
        }
        guard accepted.allows(kind) else { return "TRANSPORT_NOT_ALLOWED" }
        if kind == .usbmux && ack.wiredUsb != true { return "USB_NOT_VERIFIED" }
        return nil
    }

    internal func handleFrame(_ link: FrameLink, _ frame: Frame) {
        switch frame.type {
        case .helloAck:
            let parsedAck = try? frame.parseHeader(HelloAckHeader.self)
            var linksToClose: [FrameLink] = []
            let cfg: ConnektConfig
            let sessionStore: EndpointIdentityStore
            let shouldStartHotStandbyLan: Bool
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
                  handshake.epoch == scheduler.currentSessionEpoch else {
                lock.unlock()
                link.close()
                return
            }

            guard let ack = parsedAck, ack.acceptedPeerId == peerId, appIdsMatch(config.appId, ack.appId) else {
                if parsedAck == nil { connectionReason = "INVALID_CONNECTION_POLICY" }
                lock.unlock()
                link.close()
                return
            }

            if link is CustomFrameLink && (!allowsCustomLinkLocked || ack.connection != nil || ack.wiredUsb == true) {
                lock.unlock()
                link.close()
                return
            }
            // A LAN preference changes routing, never USB's protection from a foreign Hub.
            if let lan = link as? WebSocketFrameLink, lan.pairing == nil, config.pairingRequired, !pairings.all().isEmpty {
                lock.unlock()
                link.close()
                return
            }
            if let pairing = (link as? WebSocketFrameLink)?.pairing,
               !pairings.all().contains(pairing) || (hasActiveOrGraceSessionLocked && pairedSessionHubId != nil && pairedSessionHubId != pairing.hubId) {
                lock.unlock()
                link.close()
                return
            }
            let healthyPrimary = selectActiveLinkLocked()
            let isLowerPriorityStandby = authenticatedLinks.contains {
                $0.link.isOpen && link.kind.priority < $0.link.kind.priority
            }
            let wasInGrace = inGraceWindow
            let isResumed = ack.resumed == true
            let startedAfterConnect = handshake.startedAfterConnect
            let ackHubId = ack.hubId.trimmingCharacters(in: .whitespacesAndNewlines)
            let hubIdMismatch = currentHubId != nil && ackHubId != currentHubId
            let wouldResetReliable = ack.supportsReliableFailover
                && !isResumed
                && (observedInitialSessionStart || wasInGrace || startedAfterConnect)
            let modeMismatchWithHealthyPrimary = healthyPrimary != nil
                && (reliableMode != ack.supportsReliableFailover || (reliableMode && multipathMode != ack.supportsMultipath))
            let fresh = wouldResetReliable || hubIdMismatch || modeMismatchWithHealthyPrimary
            if let failure = policyFailureLocked(ack, kind: link.kind, fresh: fresh && !isResumed) {
                connectionReason = failure
                lock.unlock()
                link.close()
                return
            }
            // A secondary connection can only resume the session that negotiated it.
            // Once it carries traffic, the returning default LAN is a standby too.
            let parallelJoin = handshake.secondary ||
                (link.kind == .lan && lanLinkLocked(secondary: true)?.isOpen == true)
            if parallelJoin && (!supportsParallelLinks || !ack.supportsParallelLinks || !isResumed ||
                currentHubId == nil || ackHubId != currentHubId ||
                (handshake.secondary && handshake.endpoint != nil &&
                    handshake.endpoint != secondaryLanUrl.flatMap(Self.endpointKey))) {
                lock.unlock()
                link.close()
                return
            }
            if (isLowerPriorityStandby && (hubIdMismatch || wouldResetReliable || modeMismatchWithHealthyPrimary))
                || (hubIdMismatch && isResumed) {
                lock.unlock()
                link.close()
                return
            }

            // Compare actual link IDs (not TransportKind) so same-kind active replacements
            // (e.g. USB -> USB or LAN -> LAN) reliably trigger unacked-frame replay.
            let prevActiveLinkId = authenticatedLinks.first?.link.linkId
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
                    multipathState.reset()
                    stopAllLinkWritersLocked()
                    deferredMultipathReplay.removeAll()
                    failStaleInFlight = detachInFlightOperationsLocked(reason: staleReason)
                    failStaleScheduler = scheduler.detachPendingEntriesForFailure(reason: staleReason)
                    stopSecondaryLoopLocked()
                    linksToClose.append(contentsOf: authenticatedLinks.map(\.link))
                    authenticatedLinks.removeAll()
                    observedInitialSessionStart = true
                } else if !isResumed {
                    observedInitialSessionStart = true
                }
                if (prevActiveLinkId == nil && !wasInGrace) || isFreshReset {
                    multipathMode = ack.supportsMultipath
                }
                reliableMode = true
                hasConnectedOnce = true
            } else {
                if reliableMode || hasConnectedOnce || hubIdMismatch {
                    let downgradeReason = "Hub session reset; reconnected without reliable failover"
                    reliableSession.reset()
                    multipathState.reset()
                    stopAllLinkWritersLocked()
                    deferredMultipathReplay.removeAll()
                    failStaleInFlight = detachInFlightOperationsLocked(reason: downgradeReason)
                    failStaleScheduler = scheduler.detachPendingEntriesForFailure(reason: downgradeReason)
                    stopSecondaryLoopLocked()
                    linksToClose.append(contentsOf: authenticatedLinks.map(\.link))
                    authenticatedLinks.removeAll()
                }
                reliableMode = false
                multipathMode = false
                hasConnectedOnce = false
                observedInitialSessionStart = false
            }

            if isFreshReset || currentHubId == nil || !ack.supportsReliableFailover {
                currentHubId = ackHubId.isEmpty ? nil : ackHubId
                supportsParallelLinks = ack.supportsParallelLinks && currentHubId != nil
            }

            let bootstrap = link is TcpFrameLink && ack.wiredUsb == true && config.allowLan
                && config.pairingMethods.contains(.usb)
                && ack.connection?.allows(.lan) != false
            var savedUsbPairing = false
            if bootstrap, let pairing = ack.pairing,
               handshake.challengedHub == pairing.hubId, pairing.hubId == pairing.tlsSHA256,
               !handshake.forgottenHubs.contains(pairing.hubId) {
                savedUsbPairing = pairings.save(pairing)
                pairedSessionHubId = savedUsbPairing ? pairing.hubId : nil
                if savedUsbPairing {
                    linksToClose += lanLinksLocked().filter { ($0 as? WebSocketFrameLink)?.pairing?.hubId != pairing.hubId }
                    authenticatedLinks.removeAll { entry in linksToClose.contains { $0 === entry.link } }
                }
            } else if let pairedLink = link as? WebSocketFrameLink, let pairing = pairedLink.pairing {
                pairedSessionHubId = pairing.hubId
            }
            let needsBrowser = savedUsbPairing && lanEnabledRuntime && config.advanced.enableLanDiscovery
                && config.explicitLanUrl == nil && bonjourBrowser == nil
            negotiatedPolicy = ack.connection
            let binding = AcceptedLink(link: link, secondary: handshake.secondary, endpoint: handshake.endpoint)
            if let index = authenticatedLinks.firstIndex(where: {
                $0.link.kind == link.kind && $0.secondary == handshake.secondary
            }) {
                let replaced = authenticatedLinks[index].link
                stopLinkWriterLocked(replaced.linkId)
                if multipathMode {
                    multipathState.prepareReplaysForEvictedLink(replaced.linkId)
                }
                linksToClose.append(replaced)
                authenticatedLinks[index] = binding
            } else {
                func priority(_ kind: TransportKind) -> Int { negotiatedPolicy?.priority(kind) ?? kind.priority }
                let index = authenticatedLinks.firstIndex { priority($0.link.kind) < priority(link.kind) }
                authenticatedLinks.insert(binding, at: index ?? authenticatedLinks.endIndex)
            }
            if multipathMode {
                startLinkWriterLocked(link)
            }
            if prevActiveLinkId == nil || isFreshReset {
                connectionReason = wasInGrace && isResumed ? "resumed" : "connected"
            } else if selectActiveLinkLocked()?.linkId != prevActiveLinkId {
                connectionReason = linksToClose.isEmpty ? "preferred_available" : "replaced"
            }
            cfg = config
            sessionStore = store
            shouldStartHotStandbyLan = link.kind == .usbmux
                && lanEnabledRuntime
                && lanLoopTask == nil
                && (!pairings.all().isEmpty || !cfg.pairingRequired || cfg.explicitLanUrl != nil)

            if reliableMode {
                if multipathMode {
                    if isResumed && !isFreshReset {
                        let remoteRxSeq = ack.lastRxSeq ?? 0
                        let remoteStreamRx = ack.parsedStreamRxSeqs
                        if wasInGrace {
                            multipathState.prepareAllReplays(lane0RemoteRx: remoteRxSeq, streamRemoteRx: remoteStreamRx)
                            multipathState.queueAllImmediateAcks()
                        } else {
                            _ = multipathState.onAck(domain: 0, ackSeq: remoteRxSeq)
                            for (sid, seq) in remoteStreamRx {
                                _ = multipathState.onAck(domain: sid, ackSeq: seq)
                            }
                        }
                    }
                    shouldTriggerPump = true
                } else {
                    let newActiveLinkId = selectActiveLinkLocked()?.linkId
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
            }
            startHeartbeatLocked(for: link, intervalMs: ack.heartbeatIntervalMs)
            ensureReliableWatchdogLocked()
            lock.unlock()

            if needsBrowser { startBonjourBrowser(appId: cfg.appId, pairingRequired: cfg.pairingRequired, session: handshake.sessionId) }
            oldGraceTask?.cancel()
            failStaleInFlight?()
            failStaleScheduler?()
            for staleLink in linksToClose {
                staleLink.close()
            }
            if !handshake.secondary, ack.connection?.allows(.lan) != false, let urls = ack.lanUrls {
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
            let progressed = lock.withLock { () -> Bool in
                guard recordActivityLocked(link), reliableMode else { return false }
                if multipathMode {
                    let now = ProcessInfo.processInfo.systemUptime
                    let res = multipathState.onAck(domain: frame.streamId, ackSeq: ackSeq, now: now)
                    for (lid, bytes) in res.ackedBytesByLink {
                        linkProfiler.recordTxAcked(lid, bytes: bytes, now: now)
                    }
                    for (lid, rttMs) in res.rttSamplesByLink {
                        linkProfiler.recordRttMs(lid, rttMs: rttMs)
                    }
                    if let finished = res.finishedStreamId {
                        linkProfiler.removeStream(finished)
                    }
                    return res.freed > 0
                }
                return reliableSession.onAck(ackSeq) > 0
            }
            if progressed { scheduler.triggerPump() }

        case .ping:
            if let challenge = try? frame.parseHeader(PairingChallenge.self) {
                let key = lock.withLock { () -> P256.Signing.PrivateKey? in
                    guard link is TcpFrameLink, pendingLinks[link.linkId] === link,
                          let pending = pendingHandshakes[link.linkId], pending.challengedHub == nil,
                          !pending.forgottenHubs.contains(challenge.pairing_hub_id),
                          let key = pending.enrollmentKey, challenge.signedBytes != nil else { return nil }
                    pendingHandshakes[link.linkId]?.challengedHub = challenge.pairing_hub_id
                    return key
                }
                guard let key else { return }
                do {
                    let proof = try key.sign(challenge)
                    try link.sendFrame(Frame.withJsonHeader(type: .pong, headerObj: ["pairing_signature": proof]))
                } catch {
                    link.close()
                }
                return
            }
            let pong = Frame(type: .pong, payload: frame.payload.prefix(64))
            let writer: MultipathLinkWriter? = lock.withLock {
                guard recordActivityLocked(link) else { return nil }
                return multipathMode ? linkWriters[link.linkId] : nil
            }
            if let writer {
                writer.enqueueCtrl(pong)
            } else if lock.withLock({ authenticatedLinks.contains { $0.link === link } }) {
                scheduler.enqueueBestEffort(pong, forceHigh: true, explicitLink: link)
            }

        case .pong:
            lock.withLock {
                guard recordActivityLocked(link) else { return }
                if multipathMode, let rttMs = decodePongRttMs(originUptime: pingOriginUptime, payload: frame.payload) {
                    linkProfiler.recordRttMs(link.linkId, rttMs: rttMs)
                }
            }

        case .peerList:
            guard lock.withLock({ recordActivityLocked(link) }), let list = PeerListHeader.read(frame) else { return }
            let mapped = list.peers.map { $0.toPublic() }
            emitPeers(mapped, from: link)

        case .hello:
            break

        case .data, .req, .resp, .streamOpen, .streamChunk, .streamClose:
            var frame = frame
            frame.ingress = (link.linkId, link.resourceGroup)
            if frame.hasSeq { inboundDispatchLock.lock() }
            defer { if frame.hasSeq { inboundDispatchLock.unlock() } }
            lock.lock()
            guard recordActivityLocked(link) else {
                lock.unlock()
                return
            }
            if frame.type == .data {
                let ordered = reliableMode && frame.hasSeq
                let delivered = ordered ? (multipathMode ? multipathState.lane0RxSeq : reliableSession.lastContiguousSeq) : 0
                if !ordered || frame.seq > delivered {
                    let gap = ordered && frame.seq - delivered > 1
                    guard let reservation = messageBudget.tryReserve(bytes: frame.header.count + frame.payload.count, outOfOrder: gap) else {
                        // Leave it unacknowledged so the peer can replay after a slow callback drains.
                        lock.unlock()
                        handleLinkClosed(link)
                        return
                    }
                    frame.messageReservation = reservation
                }
            }
            let epoch = scheduler.currentSessionEpoch
            let replyLink: FrameLink? = reliableMode ? nil : link
            let ready: [Frame]
            var shouldAck = false
            var shouldWakePump = false
            if reliableMode && frame.hasSeq {
                if multipathMode {
                    let res = multipathState.onInboundFrame(frame, linkId: link.linkId)
                    for delivered in res.ready {
                        if let ingress = delivered.ingress {
                            linkProfiler.recordRxDelivered(ingress.link, bytes: frameAccountedBytes(delivered))
                        }
                    }
                    ready = res.ready
                    shouldWakePump = res.hasImmediateAck || res.hasPendingPeriodicAck
                    if res.hasPendingPeriodicAck { ensureReliableWatchdogLocked() }
                } else {
                    let (r, ackNow) = reliableSession.onInboundFrame(frame)
                    ready = r
                    shouldAck = ackNow
                    if !shouldAck { ensureReliableWatchdogLocked() }
                }
            } else {
                ready = [frame]
            }
            lock.unlock()

            for ordered in ready {
                guard scheduler.currentSessionEpoch == epoch else { break }
                dispatchBusinessFrame(ordered, epoch: epoch, replyLink: replyLink)
            }
            if shouldAck {
                scheduler.requestImmediateAck()
            } else if shouldWakePump || (frame.hasSeq && reliableSession.hasPendingAck) {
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
            guard !globalListeners.isEmpty || !channelListeners.isEmpty else { return }
            messageQueue.async { [weak self, reservation = frame.messageReservation] in
                defer { withExtendedLifetime(reservation) {} }
                guard self?.scheduler.currentSessionEpoch == epoch else { return }
                for listener in globalListeners { listener(msg) }
                for listener in channelListeners { listener(msg) }
            }

        case .req:
            if frame.reqId != 0 && lock.withLock({ multipathMode }) && !multipathState.reqDedup.checkAndRecord(frame.reqId) {
                return
            }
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
            let sid = frame.streamId
            // Replying to an invalid open could cancel our own writer with the same ID.
            guard sid != 0, sid & 1 == 0 else { return }
            guard let route = try? frame.parseHeader(RouteHeader.self) else { return }
            let ch = route.ch ?? ""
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
            let admitted = withSession(epoch) { () -> Bool? in
                // A repeated open must never disturb the original reader.
                guard inboundHandlers[sid] == nil else { return nil }
                guard outboundStreams.count + inboundHandlers.count < Self.maxActiveStreams else { return false }
                inboundStreams[sid] = stream
                let task = Task { [weak self] in
                    if !Task.isCancelled { await handler(stream) }
                    if !stream.isFinished { stream.cancel(reason: "stream handler returned before EOF") }
                    self?.lock.withLock {
                        if self?.inboundHandlers[sid]?.stream === stream {
                            self?.inboundHandlers.removeValue(forKey: sid)
                            self?.inboundStreams.removeValue(forKey: sid)
                        }
                    }
                }
                inboundHandlers[sid] = (stream, task)
                return true
            }
            if admitted == false {
                terminateInboundStream(streamId: sid, channel: ch, epoch: epoch, code: .queueFull, reason: "Too many active streams")
            }

        case .streamChunk:
            let inbound = withSession(epoch) { inboundStreams[frame.streamId] }
            inbound?.pushChunk(frame.payload, receivedGroup: frame.ingress?.group)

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

            // The client opens odd IDs and the Hub opens even IDs.
            if sid & 1 == 1 {
                let stream = withSession(epoch) { outboundStreams.removeValue(forKey: sid) }
                stream?.onRemoteTerminated(code: errCode, message: errMsg)
            } else {
                let stream = withSession(epoch) { inboundStreams.removeValue(forKey: sid) }
                stream?.finish(error: ConnektError(errCode, errMsg))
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

    private func startBonjourBrowser(appId: String?, pairingRequired: Bool, session: String) {
        let browser = BonjourHubBrowser(appId: appId, pairingRequired: pairingRequired, onPermissionDenied: { [weak self] in
            guard let self else { return }
            self.lock.withLock {
                if self.started && self.currentSessionId == session { self.connectionReason = "LOCAL_NETWORK_PERMISSION_DENIED" }
            }
        }) { [weak self] id, urls in
            guard let self else { return }
            self.lock.lock()
            defer { self.lock.unlock() }
            guard self.started, self.bonjourBrowser != nil, appIdsMatch(self.config.appId, appId) else { return }
            if let id {
                guard self.pairings.all().contains(where: { $0.hubId == id }) else { return }
                for url in urls.prefix(16) {
                    self.discoveredPairings[url] = id
                    if !self.discoveredLanUrls.contains(url) {
                        self.discoveredLanUrls.insert(url, at: 0)
                    }
                }
            } else {
                guard !self.config.pairingRequired else { return }
                for url in urls.prefix(16) {
                    if !self.discoveredLanUrls.contains(url) {
                        self.discoveredLanUrls.append(url)
                    }
                }
            }
            while self.discoveredLanUrls.count > 32 {
                self.discoveredPairings.removeValue(forKey: self.discoveredLanUrls.removeLast())
            }
        }
        lock.withLock {
            guard started, currentSessionId == session, lanEnabledRuntime, bonjourBrowser == nil,
                  (!pairings.all().isEmpty || !config.pairingRequired) else { return }
            bonjourBrowser = browser
            browser.start()
        }
    }

    private func startLanReconnectLoop(replacingWith initialUrl: String? = nil) {
        lock.lock()
        if lanLoopTask != nil || !started || !lanEnabledRuntime {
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
            guard started, lanEnabledRuntime else { return nil }
            // Do not dial paths the Hub excluded. Re-evaluate after this session expires.
            return (!permitsLocked(.lan) || lanLinkLocked(secondary: false)?.isOpen == true,
                    UInt64(max(1000, config.advanced.maxReconnectDelayMs)))
        }
    }

    private func collectLanCandidates() -> [String] {
        lock.lock()
        let explicit = explicitLanUrl
        let cfgUrl = config.explicitLanUrl
        let bonjour = discoveredLanUrls
        let secondary = secondaryLanUrl.flatMap(Self.endpointKey)
        let sessionStore = store
        let requirePairing = config.pairingRequired
        let known = pairings.all()
        lock.unlock()

        var out: [String] = []
        var seen = Set<String>()
        let appendUnique: (String?) -> Void = { raw in
            guard let raw else { return }
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if let key = Self.endpointKey(trimmed), key != secondary, seen.insert(key).inserted {
                out.append(trimmed)
            }
        }
        appendUnique(explicit)
        appendUnique(cfgUrl)
        for u in sessionStore.loadLanUrls() where HubPairing.secureURL(u) { appendUnique(u) }
        for pairing in known { for url in pairing.urls { appendUnique(url) } }
        for u in bonjour where HubPairing.secureURL(u) { appendUnique(u) }
        if !requirePairing {
            for u in sessionStore.loadLanUrls() where !HubPairing.secureURL(u) { appendUnique(u) }
            for u in bonjour where !HubPairing.secureURL(u) { appendUnique(u) }
        }
        return out
    }

    private func attemptLanConnection(url: URL, rawUrl: String, secondary: Bool = false) async -> Bool {
        guard lock.withLock({ started && lanEnabledRuntime && permitsLocked(.lan) }) else { return false }
        let (records, suggestedHub, timeoutMs, explicit, cached, requirePairing) = lock.withLock {
            (pairings.all(), discoveredPairings[rawUrl], config.advanced.handshakeTimeoutMs,
             explicitLanUrl == rawUrl || config.explicitLanUrl == rawUrl || secondaryLanUrl == rawUrl,
             store.loadLanUrls().contains(rawUrl), config.pairingRequired)
        }
        let wsTask: URLSessionWebSocketTask
        var pinSession: URLSession?
        var pairing: HubPairing?
        if HubPairing.secureURL(rawUrl) && !records.isEmpty {
            let choices = records.filter { record in
                suggestedHub == record.hubId || record.urls.contains(rawUrl) || explicit || cached
            }
            var opened: (URLSessionWebSocketTask, URLSession)?
            for record in choices where !Task.isCancelled {
                if let result = await PinnedWebSocket.open(url: url, pin: record.tlsSHA256, timeoutMs: timeoutMs) {
                    opened = result
                    pairing = record
                    break
                }
            }
            if let opened {
                (wsTask, pinSession) = opened
            } else if !requirePairing && explicit {
                wsTask = urlSession.webSocketTask(with: url)
                wsTask.resume()
            } else {
                return false
            }
        } else if requirePairing {
            guard explicit, url.scheme == "ws" || url.scheme == "wss" else { return false }
            // macOS apps may explicitly connect to a Hub on this same computer.
            #if os(macOS)
            guard records.isEmpty, ["127.0.0.1", "localhost", "[::1]", "::1"].contains(url.host ?? "") else { return false }
            #else
            return false
            #endif
            wsTask = urlSession.webSocketTask(with: url)
            wsTask.resume()
        } else {
            guard url.scheme == "ws" || url.scheme == "wss" else { return false }
            wsTask = urlSession.webSocketTask(with: url)
            wsTask.resume()
        }
        wsTask.maximumMessageSize = ProtocolConstants.maxPayloadLen + Int(UInt16.max) + ProtocolConstants.fixedHeaderLen + ProtocolConstants.seqFieldLen
            + ProtocolConstants.fixedHeaderLen + ProtocolConstants.seqFieldLen
        let linkId = allocLinkId()
        let link = WebSocketFrameLink(
            linkId: linkId,
            task: wsTask,
            pairing: pairing, pinnedSession: pinSession,
            onFrame: { [weak self] l, frame in self?.handleFrame(l, frame) },
            onClosed: { [weak self] l in self?.handleLinkClosed(l) }
        )

        handleLinkOpened(link, secondary: secondary, lanUrl: rawUrl)
        link.startReceiving()

        // The handshake timer closes unresponsive links on both transports.
        while !Task.isCancelled {
            let acceptedStore = lock.withLock { lanLinkLocked(secondary: secondary) === link ? store : nil }
            if let acceptedStore {
                if !secondary { acceptedStore.promoteLanUrl(rawUrl) }
                return true
            }
            if !link.isOpen {
                return false
            }
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
        // A replacement request can cancel the loop just after the ACK was accepted.
        if lock.withLock({ lanLinkLocked(secondary: secondary) === link }) { return true }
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
        authenticatedLinks.contains(where: { $0.link.isOpen }) || (reliableMode && inGraceWindow)
    }

    // Keep sends bound to their original Hub while still allowing USB/Wi-Fi migration.
    private func activeSessionEpoch() -> UInt64? {
        lock.withLock { hasActiveOrGraceSessionLocked ? scheduler.currentSessionEpoch : nil }
    }

    // Only poll while ACKs or unconfirmed frames are outstanding.
    private var needsWatchdogLocked: Bool {
        guard started && reliableMode && !authenticatedLinks.isEmpty else { return false }
        if multipathMode {
            return multipathState.hasPendingPeriodicAck || multipathState.unackedCount > 0
        }
        return reliableSession.hasPendingAck || reliableSession.unackedCount > 0
    }

    private func ensureReliableWatchdogLocked() {
        guard watchdogTask == nil, needsWatchdogLocked else { return }
        watchdogTask = Task { [weak self] in
            let tickNs = Self.nanoseconds(ReliableSession.ackFlushIntervalMs)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: tickNs)
                guard let self else { return }
                var probe: (FrameLink, MultipathLinkWriter?, Frame)?
                let work: (flush: Bool, stalled: [FrameLink])? = self.lock.withLock {
                    guard !Task.isCancelled else { return nil }
                    guard self.needsWatchdogLocked else {
                        self.watchdogTask = nil
                        return nil
                    }
                    if self.authenticatedLinks.count == 1, let link = self.selectActiveLinkLocked() {
                        let ackMs = Double(max(1, self.config.advanced.ackStallTimeoutMs))
                        let waiting: Frame?
                        if self.multipathMode {
                            let stalled = self.multipathState.stalledLinkIds(ackStallTimeoutMs: ackMs, activeLinkIds: [link.linkId])
                            waiting = stalled.isEmpty ? nil : self.multipathState.acknowledgementProbe(for: link.linkId)
                        } else {
                            waiting = (self.reliableSession.stallDurationMs() ?? 0) >= ackMs
                                ? self.reliableSession.oldestUnacknowledgedFrame : nil
                        }
                        if let waiting {
                            let now = ProcessInfo.processInfo.systemUptime
                            if let old = self.lastAckProbe, old.linkId == link.linkId,
                               old.domain == waiting.streamId, old.seq == waiting.seq {
                                let readMs = self.config.advanced.readTimeoutMs
                                if (now - old.sentAt) * 1_000 >= max(ackMs, Double(readMs > 0 ? readMs : 35_000)) {
                                    self.lastAckProbe = nil
                                    return (false, [link])
                                }
                            } else {
                                self.lastAckProbe = (link.linkId, waiting.streamId, waiting.seq, now)
                                probe = (link, self.linkWriters[link.linkId], waiting)
                            }
                        } else {
                            self.lastAckProbe = nil
                        }
                    } else {
                        self.lastAckProbe = nil
                    }
                    if self.multipathMode {
                        var stalledLinks: [FrameLink] = []
                        if self.authenticatedLinks.count >= 2 {
                            let activeIds = Set(self.authenticatedLinks.filter { $0.link.isOpen }.map(\.link.linkId))
                            let stalledIds = self.multipathState.stalledLinkIds(
                                ackStallTimeoutMs: Double(self.config.advanced.ackStallTimeoutMs),
                                activeLinkIds: activeIds
                            )
                            var remaining = self.authenticatedLinks.count
                            for lid in stalledIds where remaining >= 2 {
                                if let found = self.authenticatedLinks.first(where: { $0.link.linkId == lid && $0.link.isOpen })?.link {
                                    stalledLinks.append(found)
                                    remaining -= 1
                                }
                            }
                        }
                        return (self.multipathState.hasPendingPeriodicAck, stalledLinks)
                    }
                    if self.authenticatedLinks.count >= 2,
                       let stalledMs = self.reliableSession.stallDurationMs(),
                       stalledMs >= Double(self.config.advanced.ackStallTimeoutMs),
                       self.authenticatedLinks.allSatisfy({ $0.link.isOpen }) {
                        if let active = self.selectActiveLinkLocked() {
                            return (false, [active])
                        }
                    }
                    return (self.reliableSession.hasPendingAck, [])
                }
                guard let work else { return }
                if let (link, writer, frame) = probe {
                    if let writer { writer.enqueueCtrl(frame) }
                    else {
                        do { try link.sendFrame(frame) }
                        catch { self.handleLinkClosed(link) }
                    }
                }
                for stalled in work.stalled { self.handleLinkClosed(stalled) }
                if work.flush { self.scheduler.triggerPump() }
            }
        }
    }

    private static func nanoseconds<T: BinaryInteger>(_ milliseconds: T) -> UInt64 {
        let ms = min(max(1, UInt64(clamping: milliseconds)), UInt64.max / 1_000_000)
        return ms * 1_000_000
    }

    private func startHeartbeatLocked(for link: FrameLink, intervalMs: Int64) {
        let basePeriod = Self.nanoseconds(max(2_000, intervalMs))
        let fastProbeMs = intervalMs > 0 ? min(intervalMs, 2_000) : 2_000
        let fastPeriod = Self.nanoseconds(max(500, fastProbeMs))
        let timeout = config.advanced.readTimeoutMs > 0 ? Self.nanoseconds(config.advanced.readTimeoutMs) : UInt64.max
        let start = DispatchTime.now().uptimeNanoseconds
        lastRead[link.linkId] = start
        let initialPeriod = (multipathMode && authenticatedLinks.count >= 2)
            ? fastPeriod
            : (multipathMode ? min(basePeriod, fastPeriod) : basePeriod)
        linkTasks[link.linkId] = Task { [weak self, weak link] in
            var lastPing = start
            var delay = min(initialPeriod, timeout)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: delay)
                guard !Task.isCancelled, let self, let link, link.isOpen else { return }
                let snapshot: (last: UInt64?, isMultipath: Bool, linkCount: Int, writer: MultipathLinkWriter?) = self.lock.withLock {
                    (
                        self.lastRead[link.linkId],
                        self.multipathMode,
                        self.authenticatedLinks.count,
                        self.linkWriters[link.linkId]
                    )
                }
                guard let last = snapshot.last else { return }
                let now = DispatchTime.now().uptimeNanoseconds
                if now - last >= timeout {
                    self.handleLinkClosed(link)
                    return
                }
                let period = (snapshot.isMultipath && snapshot.linkCount >= 2) ? fastPeriod : basePeriod
                if now - lastPing >= period {
                    let ping = snapshot.isMultipath
                        ? Frame(type: .ping, payload: encodePingProbe(originUptime: self.pingOriginUptime))
                        : Frame(type: .ping)
                    if let writer = snapshot.writer {
                        writer.enqueueCtrl(ping)
                    } else {
                        do {
                            try link.sendFrame(ping)
                        } catch {
                            self.handleLinkClosed(link)
                            return
                        }
                    }
                    lastPing = now
                }
                let nextPingIn = period > (now - lastPing) ? (period - (now - lastPing)) : period
                let nextTimeoutIn = timeout > (now - last) ? (timeout - (now - last)) : 0
                let wakeCap = snapshot.isMultipath ? min(nextPingIn, fastPeriod) : nextPingIn
                delay = min(wakeCap, nextTimeoutIn)
            }
        }
    }

    private func selectActiveLinkLocked() -> FrameLink? {
        authenticatedLinks.first { $0.link.isOpen }?.link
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
                // Resume/promotion and this last replay check share the same lock. Never
                // assign the next sequence number ahead of a newly scheduled replay.
                if let replay = reliableSession.popReplay() {
                    return .replayFirst(replay, target)
                }
                let stamped = reliableSession.stampAndRecord(frame)
                ensureReliableWatchdogLocked()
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

    private func isMultipathModeActive() -> Bool {
        lock.withLock { started && reliableMode && multipathMode }
    }

    private func startLinkWriterLocked(_ link: FrameLink) {
        linkWriters.removeValue(forKey: link.linkId)?.close()
        let writer = MultipathLinkWriter(
            link: link,
            onWriteFailed: { [weak self] failedLink, _ in
                self?.linkProfiler.setHealthy(failedLink.linkId, healthy: false)
                self?.handleLinkClosed(failedLink)
            },
            onStreamDrained: { [weak self] in
                self?.scheduler.triggerPump()
            }
        )
        linkWriters[link.linkId] = writer
        linkProfiler.addLink(link, writer: writer)
    }

    private func stopLinkWriterLocked(_ linkId: UInt64) {
        linkWriters.removeValue(forKey: linkId)?.close()
        linkProfiler.removeLink(linkId)
    }

    private func stopAllLinkWritersLocked() {
        let all = Array(linkWriters.values)
        linkWriters.removeAll()
        for w in all { w.close() }
        linkProfiler.reset()
    }

    private func drainMultipathControl() -> Set<UInt32> {
        lock.withLock {
            guard started && reliableMode && multipathMode && !authenticatedLinks.isEmpty else {
                return []
            }
            let prefer = negotiatedPolicy?.prefer ?? []
            let now = ProcessInfo.processInfo.systemUptime
            var acks = multipathState.takeImmediateAcks()
            if multipathState.hasPendingPeriodicAck {
                if lastPeriodicMultipathAckFlush == 0 {
                    lastPeriodicMultipathAckFlush = now
                } else if (now - lastPeriodicMultipathAckFlush) * 1000.0 >= Double(ReliableSession.ackFlushIntervalMs) {
                    lastPeriodicMultipathAckFlush = now
                    acks.append(contentsOf: multipathState.takePendingPeriodicAcks())
                }
            } else {
                lastPeriodicMultipathAckFlush = 0
            }
            if !acks.isEmpty {
                let fallbackLinkId = (linkProfiler.selectLane0Link(prefer: prefer, now: now) ?? selectActiveLinkLocked())?.linkId
                for (domain, seq, preferredLinkId) in acks {
                    let targetId = preferredLinkId.flatMap { linkWriters[$0] != nil ? $0 : nil } ?? fallbackLinkId
                    if let targetId, let writer = linkWriters[targetId] {
                        writer.enqueueCtrl(Frame.ack(seq, streamId: domain))
                    }
                }
            }

            var blocked = Set<UInt32>()
            while true {
                let candidate: (UInt32, Frame)?
                if let id = deferredMultipathReplay.keys.first(where: { !blocked.contains($0) }),
                   let frame = deferredMultipathReplay.removeValue(forKey: id) {
                    candidate = (id, frame)
                } else {
                    candidate = multipathState.popNextReplay(excluding: blocked)
                }
                guard let (domain, replayFrame) = candidate else { return blocked }
                let targetLink: FrameLink?
                if domain == 0 {
                    targetLink = linkProfiler.selectLane0Link(prefer: prefer, now: now) ?? selectActiveLinkLocked()
                } else {
                    targetLink = linkProfiler.selectStreamLink(streamId: domain, prefer: prefer, now: now)?.0 ?? selectActiveLinkLocked()
                }
                guard let link = targetLink, let writer = linkWriters[link.linkId] else {
                    deferredMultipathReplay[domain] = replayFrame
                    blocked.insert(domain)
                    continue
                }
                if domain == 0 {
                    if writer.enqueueLane0(replayFrame) {
                        multipathState.recordReplaySent(domain: domain, seq: replayFrame.seq, linkId: link.linkId, now: now)
                    }
                } else if !writer.enqueueStream(replayFrame) {
                    deferredMultipathReplay[domain] = replayFrame
                    blocked.insert(domain)
                } else {
                    multipathState.recordReplaySent(domain: domain, seq: replayFrame.seq, linkId: link.linkId, now: now)
                }
            }
        }
    }

    private func dispatchMultipathEntry(
        frame: Frame,
        expectedEpoch: UInt64,
        explicitLink: FrameLink?
    ) -> OutboundScheduler.MultipathDispatchResult {
        lock.withLock {
            guard started, scheduler.currentSessionEpoch == expectedEpoch else {
                return .offline("Hub session expired; reconnected with fresh session")
            }
            if let explicit = explicitLink {
                if let writer = linkWriters[explicit.linkId] {
                    writer.enqueueCtrl(frame)
                    return .dispatched
                }
                return .offline("Connection closed")
            }
            guard reliableMode && multipathMode else {
                return .offline("ConnektClient is not in multipath mode")
            }
            if authenticatedLinks.isEmpty {
                if inGraceWindow {
                    return .requeueBulk
                }
                return .offline("ConnektClient is not connected")
            }
            let prefer = negotiatedPolicy?.prefer ?? []
            let now = ProcessInfo.processInfo.systemUptime
            let domain = frameDomain(frame)
            if domain == 0 {
                let scheduled = linkProfiler.selectLane0Link(prefer: prefer, forNewBusiness: frame.isReliableBusinessFrame, now: now)
                guard let link = scheduled ?? selectActiveLinkLocked(), let writer = linkWriters[link.linkId] else {
                    return .offline("ConnektClient is not connected")
                }
                let wire = frame.isReliableBusinessFrame
                    ? multipathState.stampAndRecord(frame, linkId: link.linkId, now: now)
                    : frame
                _ = writer.enqueueLane0(wire)
                ensureReliableWatchdogLocked()
                return .dispatched
            } else {
                guard let (link, migrated) = linkProfiler.selectStreamLink(streamId: domain, prefer: prefer, now: now),
                      let writer = linkWriters[link.linkId] else {
                    return .offline("ConnektClient is not connected")
                }
                if migrated && multipathState.prepareDomainReplayFromAcked(domain: domain) > 0 {
                    return .requeueAndDrain
                }
                guard writer.hasStreamCapacity else {
                    return .requeueBulk
                }
                let wire = frame.isReliableBusinessFrame
                    ? multipathState.stampAndRecord(frame, linkId: link.linkId, now: now)
                    : frame
                _ = writer.enqueueStream(wire)
                ensureReliableWatchdogLocked()
                return .dispatched
            }
        }
    }

    private static func connectionKey(_ snap: ConnectionInfo) -> String {
        "\(snap.status)|\(snap.active ?? "")|\(snap.standby)|\(snap.blocked)|\(snap.reason)|\(snap.paths.map { "\($0.transport):\($0.healthy)" })"
    }

    private func recomputeConnectionState() {
        let next: ConnectionState
        var stateObs: [@Sendable (ConnectionState) -> Void] = []
        var connObs: [@Sendable (ConnectionInfo) -> Void] = []
        var connSnapshot: ConnectionInfo? = nil
        lock.lock()
        var kinds: [TransportKind] = []
        for binding in authenticatedLinks where binding.link.isOpen && !kinds.contains(binding.link.kind) {
            kinds.append(binding.link.kind)
        }
        if let top = kinds.first {
            next = .connected(activeTransport: top, allTransports: kinds)
        } else {
            next = started ? .connecting : .disconnected
        }
        if currentState != next {
            currentState = next
            for stream in stateStreams.values { stream.yield(next) }
            stateObs = Array(stateListeners.values)
        }
        if !connectionListeners.isEmpty || !connectionStreams.isEmpty {
            let snap = connectionSnapshotLocked()
            let key = Self.connectionKey(snap)
            if key != lastEmittedConnectionKey {
                lastEmittedConnectionKey = key
                for stream in connectionStreams.values { stream.yield(snap) }
                connSnapshot = snap
                connObs = Array(connectionListeners.values)
            }
        }
        var drain = false
        if !stateObs.isEmpty || !connObs.isEmpty {
            drain = queueObserverNotification { [stateObs, connObs, connSnapshot] in
                for listener in stateObs { listener(next) }
                if let snap = connSnapshot {
                    for listener in connObs { listener(snap) }
                }
            }
        }
        lock.unlock()
        if drain { drainObserverNotifications() }
    }

    private func detachInFlightOperationsLocked(reason: String) -> (@Sendable () -> Void) {
        let endingGeneration = scheduler.currentSessionEpoch
        let inboxes = Array(fileInboxes.values)
        let reqs = Array(pendingRequests.values)
        pendingRequests.removeAll()
        let handlers = Array(incomingRequests.values) + inboundHandlers.values.map(\.task)
        incomingRequests.removeAll()
        inboundHandlers.removeAll()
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
            for inbox in inboxes { Task { await inbox.reset(endingGeneration) } }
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
            // Wake SDK readers with PEER_OFFLINE before cancelling their surrounding tasks.
            for handler in handlers { handler.cancel() }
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
        lastRxSeq: UInt64,
        streamRxSeqs: [String: UInt64] = [:],
        joinHubId: String?,
        pairingPublicKey: String?,
        pairingToken: String?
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
            caps: [ProtocolConstants.capReliableFailover, ProtocolConstants.capParallelLinks,
                   ProtocolConstants.capConnectionPolicy, ProtocolConstants.capMultipathV1, ProtocolConstants.capPeerListPayload],
            lastRxSeq: lastRxSeq,
            streamRxSeqs: streamRxSeqs.isEmpty ? nil : streamRxSeqs,
            pathId: joinHubId == nil ? nil : "secondary",
            joinHubId: joinHubId,
            // A cached peer may need to prove its identity even in USB-only mode.
            // Tell the Hub to verify it without issuing a wireless credential.
            connection: config.wireConnectionPolicy ?? (pairingPublicKey != nil && !config.allowLan
                ? try? ConnectionPolicy(allow: ["usb"]) : nil),
            pairingPublicKey: pairingPublicKey,
            pairingToken: pairingToken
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
