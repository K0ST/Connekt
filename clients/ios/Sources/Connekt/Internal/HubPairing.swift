import Foundation
import Security
import CryptoKit

/// A secret delivered by the verified USB handshake. Never expose it in diagnostics or discovery.
internal struct HubPairing: Codable, Equatable, Sendable {
    let hubId: String
    let tlsSHA256: String
    let token: String
    let urls: [String]
    enum CodingKeys: String, CodingKey {
        case hubId = "hub_id", tlsSHA256 = "tls_sha256", token, urls
    }

    static func secureURL(_ raw: String) -> Bool {
        guard let parts = URLComponents(string: raw), parts.scheme?.lowercased() == "wss",
              let host = parts.host, !host.isEmpty, parts.user == nil, parts.password == nil,
              parts.fragment == nil, parts.port.map({ (1...65535).contains($0) }) ?? true else { return false }
        return true
    }

    var valid: Bool {
        func hex256(_ str: String) -> Bool {
            str.utf8.count == 64 && str.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
        }
        return !hubId.isEmpty && hubId.utf8.count <= 128 && hex256(tlsSHA256) && hex256(token)
            && urls.count <= 64 && urls.allSatisfy(Self.secureURL)
    }
}

internal struct PairingChallenge: Codable {
    let pairing_hub_id: String
    let pairing_challenge: String

    var signedBytes: Data? {
        guard [pairing_hub_id, pairing_challenge].allSatisfy({ value in
            value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
        }) else { return nil }
        return Data(("Connekt USB pairing v1\n" + pairing_hub_id + "\n" + pairing_challenge).utf8)
    }
}

extension Data {
    fileprivate var pairingHex: String { map { String(format: "%02x", $0) }.joined() }
}

extension P256.Signing.PrivateKey {
    var enrollmentPublicKey: String { publicKey.x963Representation.pairingHex }

    func sign(_ challenge: PairingChallenge) throws -> String {
        guard let bytes = challenge.signedBytes else { throw ConnektError(.invalidRequest, "Invalid pairing challenge") }
        return try signature(for: bytes).derRepresentation.pairingHex
    }

    func signMessage(_ text: String) throws -> String {
        try signature(for: Data(text.utf8)).derRepresentation.pairingHex
    }
}

/// One Keychain item per trusted Hub, scoped to the app, product and client identity.
internal final class PairingStore: @unchecked Sendable {
    private let service: String
    private let ephemeral: Bool
    private let lock = NSLock()
    private var memory: [String: HubPairing] = [:]
    private var ephemeralKey: P256.Signing.PrivateKey?

    init(appId: String?, peerId: String, ephemeral: Bool) {
        let scope = [Bundle.main.bundleIdentifier ?? "", appId ?? "", peerId]
        let bytes = Data(scope.map { Data($0.utf8).base64EncodedString() }.joined(separator: ".").utf8)
        self.service = "dev.mobra.connekt.pairing.v1." + Data(SHA256.hash(data: bytes)).base64EncodedString()
        self.ephemeral = ephemeral
    }

    private var query: [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service]
    }

    /// The enrollment signing key stays in this app's Keychain when a Hub is forgotten.
    /// A concurrent first launch must reuse the key that won the add operation.
    func signingKey(createIfMissing: Bool = true) -> P256.Signing.PrivateKey? {
        if ephemeral {
            return lock.withLock {
                if ephemeralKey == nil && createIfMissing { ephemeralKey = P256.Signing.PrivateKey() }
                return ephemeralKey
            }
        }
        var item: [CFString: Any] = [kSecClass: kSecClassGenericPassword,
                                     kSecAttrService: service + ".enrollment", kSecAttrAccount: "key"]
        func existing() -> (OSStatus, P256.Signing.PrivateKey?) {
            var read = item
            read[kSecReturnData] = true
            var value: CFTypeRef?
            let status = SecItemCopyMatching(read as CFDictionary, &value)
            guard status == errSecSuccess, let raw = value as? Data else { return (status, nil) }
            return (status, try? P256.Signing.PrivateKey(rawRepresentation: raw))
        }
        let (status, stored) = existing()
        guard status == errSecItemNotFound else { return stored }
        guard createIfMissing else { return nil }
        let key = P256.Signing.PrivateKey()
        item[kSecValueData] = key.rawRepresentation
        #if os(iOS)
        item[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        #endif
        let added = SecItemAdd(item as CFDictionary, nil)
        if added == errSecDuplicateItem {
            item.removeValue(forKey: kSecValueData)
            item.removeValue(forKey: kSecAttrAccessible)
            return existing().1
        }
        return added == errSecSuccess ? key : nil
    }

    func all() -> [HubPairing] {
        if ephemeral { return lock.withLock { Array(memory.values) } }
        var request = query
        request[kSecMatchLimit] = kSecMatchLimitAll
        request[kSecReturnAttributes] = true
        var found: CFTypeRef?
        guard SecItemCopyMatching(request as CFDictionary, &found) == errSecSuccess,
              let rows = found as? [[CFString: Any]] else { return [] }
        return rows.compactMap { row in
            guard let id = row[kSecAttrAccount] as? String else { return nil }
            var item = query
            item[kSecAttrAccount] = id
            item[kSecReturnData] = true
            var value: CFTypeRef?
            guard SecItemCopyMatching(item as CFDictionary, &value) == errSecSuccess,
                  let data = value as? Data,
                  let pairing = try? JSONDecoder().decode(HubPairing.self, from: data),
                  pairing.valid && pairing.hubId == id else { return nil }
            return pairing
        }
    }

    func save(_ pairing: HubPairing) -> Bool {
        guard pairing.valid else { return false }
        if ephemeral { lock.withLock { memory[pairing.hubId] = pairing }; return true }
        guard let data = try? JSONEncoder().encode(pairing) else { return false }
        var item = query
        item[kSecAttrAccount] = pairing.hubId
        var values: [CFString: Any] = [kSecValueData: data]
        #if os(iOS)
        values[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        #endif
        let result = SecItemAdd(item.merging(values) { _, new in new } as CFDictionary, nil)
        if result == errSecDuplicateItem {
            return SecItemUpdate(item as CFDictionary, values as CFDictionary) == errSecSuccess
        }
        return result == errSecSuccess
    }

    func forget(_ hubId: String) -> Bool {
        if ephemeral { return lock.withLock { memory.removeValue(forKey: hubId) != nil } }
        var item = query
        item[kSecAttrAccount] = hubId
        return SecItemDelete(item as CFDictionary) == errSecSuccess
    }
}

/// Manual mode and the macOS loopback exception may only dial caller-specified URLs.
internal final class ExplicitEndpointDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// Dedicated to one TLS connection. A trusted CA, redirect or TLS session cache cannot
/// stand in for the exact leaf certificate received over the cable.
internal final class PinnedWebSocket: NSObject, URLSessionWebSocketDelegate, @unchecked Sendable {
    private let pin: String
    private let lock = NSLock()
    private var verified = false
    private let state: AsyncStream<Bool>.Continuation

    init(pin: String, state: AsyncStream<Bool>.Continuation) {
        self.pin = pin
        self.state = state
    }

    static func matches(certificateDER: Data, pin: String) -> Bool {
        SHA256.hash(data: certificateDER).map { String(format: "%02x", $0) }.joined() == pin
    }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate],
              let leaf = chain.first, Self.matches(certificateDER: SecCertificateCopyData(leaf) as Data, pin: pin)
        else {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return
        }
        lock.withLock { verified = true }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        state.yield(lock.withLock { verified })
        state.finish()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        state.finish()
    }

    static func open(url: URL, pin: String, timeoutMs: Int) async -> (URLSessionWebSocketTask, URLSession)? {
        guard HubPairing.secureURL(url.absoluteString) else { return nil }
        let (events, state) = AsyncStream<Bool>.makeStream()
        let delegate = PinnedWebSocket(pin: pin, state: state)
        let config = URLSessionConfiguration.ephemeral
        config.urlCredentialStorage = nil
        config.httpCookieStorage = nil
        config.urlCache = nil
        config.tlsMinimumSupportedProtocolVersion = .TLSv12
        let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
        let task = session.webSocketTask(with: url)
        task.resume()
        let verified = await withTaskGroup(of: Bool.self) { group in
            group.addTask {
                for await ok in events { return ok }
                return false
            }
            group.addTask {
                try? await Task.sleep(nanoseconds: UInt64(max(1, min(timeoutMs, 60_000))) * 1_000_000)
                return false
            }
            let result = await group.next() ?? false
            group.cancelAll()
            return result
        }
        guard verified, !Task.isCancelled else { session.invalidateAndCancel(); return nil }
        return (task, session)
    }
}

/// Independent clients in the same app need distinct peer IDs while they overlap.
/// Reuse the first free slot on a subsequent app launch so its USB pairing still works.
internal final class ClientPeerLease: @unchecked Sendable {
    private static let lock = NSLock()
    private static var occupied = Set<String>()
    private let key: String
    let peerId: String

    init(appId: String?, defaults: UserDefaults = .standard) {
        let prefix = "dev.mobra.connekt.client-slot." + Data((appId ?? "").utf8).base64EncodedString() + "."
        Self.lock.lock()
        defer { Self.lock.unlock() }
        var slot = 0
        while Self.occupied.contains(prefix + String(slot)) { slot += 1 }
        key = prefix + String(slot)
        Self.occupied.insert(key)
        peerId = defaults.string(forKey: key) ?? EndpointIdentityStore.makePeerId()
        defaults.set(peerId, forKey: key)
    }

    deinit { _ = Self.lock.withLock { Self.occupied.remove(key) } }
}
