import Foundation
import Network

/// Abstract bidirectional framed link handed off from a transport backend to `SessionManager`.
internal protocol FrameLink: AnyObject, Sendable {
    var linkId: UInt64 { get }
    var kind: TransportKind { get }
    var resourceGroup: String { get }
    var isOpen: Bool { get }
    func sendFrame(_ frame: Frame) throws
    func sendFrameAsync(_ frame: Frame) async throws
    func close()
}

extension FrameLink {
    var resourceGroup: String { physicalGroup(kind) }
}

/// Persistent storage for last known PC Hub LAN WebSocket URLs and stable peer identity.
internal final class EndpointIdentityStore: @unchecked Sendable {
    // All clients update the same UserDefaults keys, including during first launch.
    private static let lock = NSLock()
    private let defaults: UserDefaults
    private let persistUrls: Bool
    private let peerKey = "dev.mobra.connekt.peer_id"
    private let deviceKey = "dev.mobra.connekt.device_id"
    private let lanUrlsKey: String

    init(persistUrls: Bool, appId: String? = nil, defaults: UserDefaults = .standard) {
        self.persistUrls = persistUrls
        self.defaults = defaults
        // Preserve the existing key for unscoped clients. Use the full ID, not the
        // USB port hash, because unrelated products can share a port range.
        let suffix = appId.map { "." + Data($0.utf8).base64EncodedString() } ?? ""
        self.lanUrlsKey = "dev.mobra.connekt.lan_urls" + suffix
    }

    func loadOrCreateDeviceId() -> String {
        Self.lock.lock()
        defer { Self.lock.unlock() }
        if let existing = defaults.string(forKey: deviceKey), !existing.isEmpty {
            return existing
        }
        let created = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()
        defaults.set(String(created), forKey: deviceKey)
        return String(created)
    }

    func loadOrCreatePeerId() -> String {
        Self.lock.lock()
        defer { Self.lock.unlock() }
        if let existing = defaults.string(forKey: peerKey), !existing.isEmpty {
            return existing
        }
        let created = Self.makePeerId()
        defaults.set(created, forKey: peerKey)
        return created
    }

    static func makePeerId() -> String {
        let bundle = Bundle.main.bundleIdentifier?.trimmingCharacters(in: .whitespacesAndNewlines)
        let prefix = (bundle?.isEmpty == false) ? bundle! : "ios"
        let shortId = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(10).lowercased()
        return "\(prefix):\(shortId)"
    }

    func loadLanUrls() -> [String] {
        Self.lock.lock()
        defer { Self.lock.unlock() }
        guard persistUrls else { return [] }
        return defaults.stringArray(forKey: lanUrlsKey) ?? []
    }

    func promoteLanUrl(_ url: String) {
        let trimmed = url.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("ws://") || trimmed.hasPrefix("wss://") else { return }
        Self.lock.lock()
        defer { Self.lock.unlock() }
        var list = persistUrls ? (defaults.stringArray(forKey: lanUrlsKey) ?? []) : []
        list.removeAll { $0 == trimmed }
        list.insert(trimmed, at: 0)
        if list.count > 8 {
            list = Array(list.prefix(8))
        }
        if persistUrls {
            defaults.set(list, forKey: lanUrlsKey)
        }
    }

    func clearLanUrls() {
        guard persistUrls else { return }
        Self.lock.lock()
        defer { Self.lock.unlock() }
        defaults.removeObject(forKey: lanUrlsKey)
    }
}

// MARK: - USB Loopback Listener (127.0.0.1:19530..19539 for PC usbmuxd)

internal final class TcpFrameLink: FrameLink, @unchecked Sendable {
    let linkId: UInt64
    let kind: TransportKind = .usbmux

    private let connection: NWConnection
    private let queue: DispatchQueue
    private let decoder = FrameStreamDecoder()
    private let lock = NSLock()
    private var open = true
    private let onFrame: @Sendable (FrameLink, Frame) -> Void
    private let onClosed: @Sendable (FrameLink) -> Void

    init(
        linkId: UInt64,
        connection: NWConnection,
        queue: DispatchQueue,
        onFrame: @escaping @Sendable (FrameLink, Frame) -> Void,
        onClosed: @escaping @Sendable (FrameLink) -> Void
    ) {
        self.linkId = linkId
        self.connection = connection
        self.queue = queue
        self.onFrame = onFrame
        self.onClosed = onClosed
    }

    var isOpen: Bool {
        lock.lock()
        defer { lock.unlock() }
        return open
    }

    func start() {
        connection.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            switch state {
            case .failed, .cancelled:
                self.handleClose()
            default:
                break
            }
        }
        connection.start(queue: queue)
        receiveLoop()
    }

    func sendFrame(_ frame: Frame) throws {
        guard isOpen else {
            throw ConnektError(.peerOffline, "USB link is closed")
        }
        let encoded = try frame.encode()
        connection.send(content: encoded, completion: .contentProcessed { [weak self] err in
            if err != nil {
                self?.close()
            }
        })
    }

    func sendFrameAsync(_ frame: Frame) async throws {
        guard isOpen else {
            throw ConnektError(.peerOffline, "USB link is closed")
        }
        let encoded = try frame.encode()
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            connection.send(content: encoded, completion: .contentProcessed { err in
                if let err {
                    cont.resume(throwing: ConnektError(.peerOffline, err.localizedDescription))
                } else {
                    cont.resume()
                }
            })
        }
    }

    func close() {
        let shouldClose: Bool
        lock.lock()
        shouldClose = open
        open = false
        lock.unlock()
        if shouldClose {
            connection.cancel()
            onClosed(self)
        }
    }

    private func handleClose() {
        let shouldNotify: Bool
        lock.lock()
        shouldNotify = open
        open = false
        lock.unlock()
        if shouldNotify {
            onClosed(self)
        }
    }

    private func receiveLoop() {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, isComplete, error in
            guard let self else { return }
            if let data, !data.isEmpty {
                do {
                    let frames = try self.decoder.append(data)
                    for frame in frames {
                        self.onFrame(self, frame)
                    }
                } catch {
                    self.close()
                    return
                }
            }
            if isComplete || error != nil {
                self.close()
                return
            }
            if self.isOpen {
                self.receiveLoop()
            }
        }
    }
}

/// Binds a local `NWListener` on `127.0.0.1` within `portRange` (`19530...19539`) so PC
/// `UsbmuxTransport` can dial in over USB without triggering iOS Local Network permission prompts.
internal final class UsbLoopbackServer: @unchecked Sendable {
    private let portRange: ClosedRange<UInt16>
    private let queue = DispatchQueue(label: "dev.mobra.connekt.usb-listener")
    private let lock = NSLock()
    private var listener: NWListener?
    private var boundPortValue: UInt16?
    private var running = false
    private let nextLinkId: @Sendable () -> UInt64
    private let onAccept: @Sendable (TcpFrameLink) -> Void
    private let onFrame: @Sendable (FrameLink, Frame) -> Void
    private let onClosed: @Sendable (FrameLink) -> Void

    init(
        portRange: ClosedRange<UInt16>,
        nextLinkId: @escaping @Sendable () -> UInt64,
        onAccept: @escaping @Sendable (TcpFrameLink) -> Void,
        onFrame: @escaping @Sendable (FrameLink, Frame) -> Void,
        onClosed: @escaping @Sendable (FrameLink) -> Void
    ) {
        self.portRange = portRange
        self.nextLinkId = nextLinkId
        self.onAccept = onAccept
        self.onFrame = onFrame
        self.onClosed = onClosed
    }

    var boundPort: UInt16? {
        lock.lock()
        defer { lock.unlock() }
        return boundPortValue
    }

    func start() {
        lock.lock()
        if running {
            lock.unlock()
            return
        }
        running = true
        lock.unlock()
        tryBind(port: portRange.lowerBound)
    }

    func stop() {
        lock.lock()
        running = false
        let current = listener
        listener = nil
        boundPortValue = nil
        lock.unlock()
        current?.cancel()
    }

    private func tryBind(port: UInt16) {
        lock.lock()
        let isRunning = running
        lock.unlock()
        guard isRunning, port <= portRange.upperBound else { return }

        guard let nwPort = NWEndpoint.Port(rawValue: port) else {
            if port < portRange.upperBound {
                tryBind(port: port + 1)
            }
            return
        }

        let tcpOpts = NWProtocolTCP.Options()
        tcpOpts.noDelay = true
        let params = NWParameters(tls: nil, tcp: tcpOpts)
        params.allowLocalEndpointReuse = true
        params.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: nwPort)

        do {
            let newListener = try NWListener(using: params)
            newListener.stateUpdateHandler = { [weak self] state in
                guard let self else { return }
                switch state {
                case .ready:
                    self.lock.lock()
                    self.boundPortValue = port
                    self.lock.unlock()
                case .failed:
                    newListener.cancel()
                    if port < self.portRange.upperBound {
                        self.tryBind(port: port + 1)
                    }
                default:
                    break
                }
            }
            newListener.newConnectionHandler = { [weak self] conn in
                guard let self else { return }
                let link = TcpFrameLink(
                    linkId: self.nextLinkId(),
                    connection: conn,
                    queue: self.queue,
                    onFrame: self.onFrame,
                    onClosed: self.onClosed
                )
                self.onAccept(link)
                link.start()
            }
            lock.lock()
            listener = newListener
            lock.unlock()
            newListener.start(queue: queue)
        } catch {
            if port < portRange.upperBound {
                tryBind(port: port + 1)
            }
        }
    }
}

// MARK: - LAN Binary WebSocket Link & Bonjour Discovery

internal final class WebSocketFrameLink: FrameLink, @unchecked Sendable {
    let linkId: UInt64
    let kind: TransportKind = .lan

    private let task: URLSessionWebSocketTask
    let pairing: HubPairing?
    private let pinnedSession: URLSession?
    private let lock = NSLock()
    private var open = true
    private let onFrame: @Sendable (FrameLink, Frame) -> Void
    private let onClosed: @Sendable (FrameLink) -> Void

    init(
        linkId: UInt64,
        task: URLSessionWebSocketTask,
        pairing: HubPairing? = nil,
        pinnedSession: URLSession? = nil,
        onFrame: @escaping @Sendable (FrameLink, Frame) -> Void,
        onClosed: @escaping @Sendable (FrameLink) -> Void
    ) {
        self.linkId = linkId
        self.task = task
        self.pairing = pairing
        self.pinnedSession = pinnedSession
        self.onFrame = onFrame
        self.onClosed = onClosed
    }

    var isOpen: Bool {
        lock.lock()
        defer { lock.unlock() }
        return open
    }

    func startReceiving() {
        receiveNext()
    }

    func sendFrame(_ frame: Frame) throws {
        guard isOpen else {
            throw ConnektError(.peerOffline, "LAN WebSocket link is closed")
        }
        let encoded = try frame.encode()
        task.send(.data(encoded)) { [weak self] err in
            if err != nil {
                self?.close()
            }
        }
    }

    func sendFrameAsync(_ frame: Frame) async throws {
        guard isOpen else {
            throw ConnektError(.peerOffline, "LAN WebSocket link is closed")
        }
        let encoded = try frame.encode()
        do {
            try await task.send(.data(encoded))
        } catch {
            close()
            throw ConnektError(.peerOffline, error.localizedDescription)
        }
    }

    func close() {
        let shouldClose: Bool
        lock.lock()
        shouldClose = open
        open = false
        lock.unlock()
        if shouldClose {
            task.cancel(with: .normalClosure, reason: nil)
            pinnedSession?.invalidateAndCancel()
            onClosed(self)
        }
    }

    private func receiveNext() {
        task.receive { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let message):
                switch message {
                case .data(let data):
                    if let frame = try? Frame.decode(data) {
                        self.onFrame(self, frame)
                    }
                case .string:
                    break
                @unknown default:
                    break
                }
                if self.isOpen {
                    self.receiveNext()
                }
            case .failure:
                self.close()
            }
        }
    }
}

/// Zero-entitlement Bonjour (`_connekt._tcp`) browser using Apple `Network.framework`.
internal final class BonjourHubBrowser: @unchecked Sendable {
    private let queue = DispatchQueue(label: "dev.mobra.connekt.bonjour")
    private let lock = NSLock()
    private var browser: NWBrowser?
    private let appId: String?
    private let pairingRequired: Bool
    private let onDiscoveredUrls: @Sendable (String?, [String]) -> Void
    private let onPermissionDenied: @Sendable () -> Void

    init(appId: String?, pairingRequired: Bool = true, onPermissionDenied: @escaping @Sendable () -> Void,
         onDiscoveredUrls: @escaping @Sendable (String?, [String]) -> Void) {
        self.onPermissionDenied = onPermissionDenied
        self.appId = appId
        self.pairingRequired = pairingRequired
        self.onDiscoveredUrls = onDiscoveredUrls
    }

    static func urls(from record: NWTXTRecord, appId: String?, pairingRequired: Bool = true) -> [String] {
        guard appIdsMatch(appId, record["app_id"]), let urls = record["lan_urls"] else { return [] }
        let id = record["pairing_hub_id"]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let parsed = urls.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
        if !id.isEmpty {
            return parsed.filter(HubPairing.secureURL)
        }
        guard !pairingRequired else { return [] }
        return parsed.filter { $0.hasPrefix("ws://") || $0.hasPrefix("wss://") }
    }

    func start() {
        lock.lock()
        if browser != nil {
            lock.unlock()
            return
        }
        let params = NWParameters()
        params.includePeerToPeer = false
        let newBrowser = NWBrowser(for: .bonjourWithTXTRecord(type: "_connekt._tcp", domain: nil), using: params)
        browser = newBrowser
        lock.unlock()

        newBrowser.browseResultsChangedHandler = { [weak self] results, _ in
            guard let self else { return }
            for result in results {
                if case .bonjour(let txtRecord) = result.metadata {
                    let urls = Self.urls(from: txtRecord, appId: self.appId, pairingRequired: self.pairingRequired)
                    if !urls.isEmpty {
                        let rawId = txtRecord["pairing_hub_id"]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                        self.onDiscoveredUrls(rawId.isEmpty ? nil : rawId, urls)
                    }
                }
            }
        }
        newBrowser.stateUpdateHandler = { [weak self] state in
            if case .waiting(let error) = state {
                switch error {
                case .dns(-65570), .posix(.EACCES), .posix(.EPERM): self?.onPermissionDenied()
                default: break
                }
            }
        }
        newBrowser.start(queue: queue)
    }

    func stop() {
        lock.lock()
        let current = browser
        browser = nil
        lock.unlock()
        current?.cancel()
    }
}
