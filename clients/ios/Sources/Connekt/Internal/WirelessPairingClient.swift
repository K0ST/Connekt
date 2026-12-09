import CryptoKit
import Foundation
import Network
import Security

internal struct ParsedQrPairing: Equatable, Sendable {
    let hubId: String
    let secret: String
    let urls: [String]
    let appId: String
}

/// Opens a TLS WebSocket to `/pair`, either pinning an exact leaf cert (`pin != nil`)
/// or capturing the presented leaf certificate SHA-256 (`pin == nil`, authenticated later by CPace/SAS).
internal final class PairingWebSocketDelegate: NSObject, URLSessionWebSocketDelegate, @unchecked Sendable {
    private let expectedPin: String?
    private let lock = NSLock()
    private var capturedPin: String?
    private var statusCode: Int = 0
    private let state: AsyncStream<Result<String, Error>>.Continuation

    init(expectedPin: String?, state: AsyncStream<Result<String, Error>>.Continuation) {
        self.expectedPin = expectedPin
        self.state = state
    }

    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate],
              let leaf = chain.first else {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return
        }
        let der = SecCertificateCopyData(leaf) as Data
        let sha = SHA256.hash(data: der).map { String(format: "%02x", $0) }.joined()
        if let expectedPin, sha != expectedPin {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return
        }
        lock.withLock { capturedPin = sha }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }

    func urlSession(
        _ session: URLSession,
        webSocketTask: URLSessionWebSocketTask,
        didOpenWithProtocol protocol: String?
    ) {
        let pin = lock.withLock { capturedPin }
        if let pin {
            state.yield(.success(pin))
        } else {
            state.yield(.failure(ConnektError(.internalError, "Missing Hub TLS certificate")))
        }
        state.finish()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let httpStatus = (task.response as? HTTPURLResponse)?.statusCode ?? 0
        lock.withLock { statusCode = httpStatus }
        if httpStatus == 403 {
            state.yield(.failure(ConnektError(.invalidRequest, "NO_ACTIVE_CODE: Hub is not accepting wireless pairing right now")))
        } else if httpStatus == 429 {
            state.yield(.failure(ConnektError(.invalidRequest, "PAIRING_BUSY: Hub has too many concurrent pairing attempts")))
        } else {
            state.yield(.failure(ConnektError(.peerOffline, error?.localizedDescription ?? "Pairing connection failed")))
        }
        state.finish()
    }

    static func open(
        url: URL,
        expectedPin: String?,
        timeoutMs: Int
    ) async throws -> (URLSessionWebSocketTask, URLSession, String) {
        let (events, cont) = AsyncStream<Result<String, Error>>.makeStream()
        let delegate = PairingWebSocketDelegate(expectedPin: expectedPin, state: cont)
        let config = URLSessionConfiguration.ephemeral
        config.urlCredentialStorage = nil
        config.httpCookieStorage = nil
        config.urlCache = nil
        config.tlsMinimumSupportedProtocolVersion = .TLSv12
        let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
        let task = session.webSocketTask(with: url)
        task.resume()
        let result: Result<String, Error> = await withTaskGroup(of: Result<String, Error>.self) { group in
            group.addTask {
                for await ev in events { return ev }
                return .failure(ConnektError(.peerOffline, "Pairing connection closed"))
            }
            group.addTask {
                try? await Task.sleep(nanoseconds: UInt64(max(500, min(timeoutMs, 60_000))) * 1_000_000)
                return .failure(ConnektError(.timeout, "Timed out connecting to Hub pairing endpoint"))
            }
            let first = await group.next() ?? .failure(ConnektError(.peerOffline, "Pairing connection aborted"))
            group.cancelAll()
            return first
        }
        switch result {
        case .success(let pin):
            return (task, session, pin)
        case .failure(let err):
            task.cancel(with: .normalClosure, reason: nil)
            session.invalidateAndCancel()
            throw err
        }
    }
}

internal enum WirelessPairingClient {
    private static let maxAutoCodeCandidates = 5

    static func normalizeSixDigitCode(_ raw: String) -> String? {
        let stripped = raw
            .replacingOccurrences(of: "-", with: "")
            .replacingOccurrences(of: " ", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard stripped.count == 6, stripped.utf8.allSatisfy({ (48...57).contains($0) }) else {
            return nil
        }
        return stripped
    }

    static func toPairUrl(_ wsUrl: String) -> URL? {
        guard var parts = URLComponents(string: wsUrl),
              parts.scheme?.lowercased() == "wss",
              let host = parts.host, !host.isEmpty else {
            return nil
        }
        parts.path = "/pair"
        parts.query = nil
        parts.fragment = nil
        return parts.url
    }

    static func parseQrPayload(_ raw: String) -> ParsedQrPairing? {
        guard let parts = URLComponents(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
              parts.scheme?.lowercased() == "connekt",
              parts.host?.lowercased() == "pair",
              let items = parts.queryItems else {
            return nil
        }
        var version = ""
        var hubId = ""
        var secret = ""
        var appId = ""
        var urls: [String] = []
        for item in items {
            let value = item.value ?? ""
            switch item.name {
            case "v": version = value
            case "h": hubId = value.lowercased()
            case "s": secret = value.lowercased()
            case "a": appId = value.trimmingCharacters(in: .whitespacesAndNewlines)
            case "u":
                if HubPairing.secureURL(value), urls.count < 8, !urls.contains(value) {
                    urls.append(value)
                }
            default: break
            }
        }
        guard version == "1", isHex(hubId, length: 64), isHex(secret, length: 32) else {
            return nil
        }
        return ParsedQrPairing(hubId: hubId, secret: secret, urls: urls, appId: appId)
    }

    static func discoverHubs(session: SessionManager, timeoutMs: Int = 2_500) async throws -> [DiscoveredHubInfo] {
        let ctx = session.wirelessPairingContext()
        guard ctx.config.allowLan else {
            throw ConnektError(.invalidRequest, "LAN transport is disabled in transports")
        }
        let pairedIds = Set(ctx.pairings.all().map(\.hubId))
        let expectedAppId = ctx.config.appId
        let clampedMs = max(300, min(timeoutMs, 15_000))

        final class Collector: @unchecked Sendable {
            let lock = NSLock()
            var hubs: [String: DiscoveredHubInfo] = [:]
            var denied = false
        }
        let collector = Collector()
        let queue = DispatchQueue(label: "dev.mobra.connekt.wireless-discover")
        let params = NWParameters()
        params.includePeerToPeer = false
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_connekt._tcp", domain: nil), using: params)

        browser.browseResultsChangedHandler = { results, _ in
            for result in results {
                guard case .bonjour(let txt) = result.metadata else { continue }
                guard appIdsMatch(expectedAppId, txt["app_id"]) else { continue }
                let hubId = (txt["pairing_hub_id"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
                guard isHex(hubId, length: 64) else { continue }
                let rawUrls = (txt["lan_urls"] ?? "")
                    .split(separator: ",")
                    .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                    .filter(HubPairing.secureURL)
                guard !rawUrls.isEmpty else { continue }
                var methods = Set<PairingMethod>()
                if let rawMethods = txt["pairing_methods"] {
                    for part in rawMethods.split(separator: ",") {
                        let name = part.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
                        if name == "code" { methods.insert(.code) }
                        if name == "approval" { methods.insert(.approval) }
                    }
                }
                let name: String
                if case .service(let svcName, _, _, _) = result.endpoint {
                    name = svcName
                } else {
                    name = "Connekt Hub"
                }
                let info = DiscoveredHubInfo(
                    hubId: hubId,
                    name: name,
                    urls: rawUrls,
                    pairingMethods: methods,
                    alreadyPaired: pairedIds.contains(hubId)
                )
                collector.lock.withLock {
                    if let prev = collector.hubs[hubId] {
                        let mergedUrls = Array(NSOrderedSet(array: prev.urls + info.urls)) as? [String] ?? info.urls
                        collector.hubs[hubId] = DiscoveredHubInfo(
                            hubId: hubId,
                            name: info.name.isEmpty ? prev.name : info.name,
                            urls: mergedUrls,
                            pairingMethods: prev.pairingMethods.union(info.pairingMethods),
                            alreadyPaired: info.alreadyPaired
                        )
                    } else {
                        collector.hubs[hubId] = info
                    }
                }
            }
        }
        browser.stateUpdateHandler = { state in
            if case .waiting(let err) = state {
                switch err {
                case .dns(-65570), .posix(.EACCES), .posix(.EPERM):
                    collector.lock.withLock { collector.denied = true }
                default: break
                }
            }
        }
        browser.start(queue: queue)
        try? await Task.sleep(nanoseconds: UInt64(clampedMs) * 1_000_000)
        browser.cancel()

        let (denied, list) = collector.lock.withLock { (collector.denied, Array(collector.hubs.values)) }
        if denied && list.isEmpty {
            throw ConnektError(.permissionDenied, "Local Network permission was denied")
        }
        return list.sorted { a, b in
            let aActive = a.supportsApproval || a.supportsCode
            let bActive = b.supportsApproval || b.supportsCode
            if aActive != bActive { return aActive }
            return a.name < b.name
        }
    }

    static func pairWithCode(
        session: SessionManager,
        codeOrQr: String,
        target: DiscoveredHubInfo? = nil,
        timeoutMs: Int = 15_000
    ) async throws -> PairedHub {
        let ctx = session.wirelessPairingContext()
        guard ctx.config.allowLan else {
            throw ConnektError(.invalidRequest, "LAN transport is disabled in transports")
        }
        guard ctx.config.pairingMethods.contains(.code) else {
            throw ConnektError(.invalidRequest, "PairingMethod.code is not enabled in pairing.methods")
        }
        let trimmed = codeOrQr.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.lowercased().hasPrefix("connekt://pair") {
            guard let qr = parseQrPayload(trimmed) else {
                throw ConnektError(.invalidRequest, "Invalid Connekt QR pairing payload")
            }
            guard appIdsMatch(ctx.config.appId, qr.appId) else {
                throw ConnektError(.invalidRequest, "APP_ID_MISMATCH: QR code belongs to a different appId")
            }
            return try await pairWithQr(session: session, qr: qr, timeoutMs: timeoutMs)
        }
        guard let pin = normalizeSixDigitCode(trimmed) else {
            throw ConnektError(.invalidRequest, "Expected a 6-digit pairing code or connekt://pair QR string")
        }
        return try await pairWithShortCode(session: session, pin: pin, target: target, timeoutMs: timeoutMs)
    }

    static func requestPairing(
        session: SessionManager,
        hub: DiscoveredHubInfo,
        onVerificationCode: (@Sendable (String) -> Void)? = nil,
        timeoutMs: Int = 65_000
    ) async throws -> PairedHub {
        let ctx = session.wirelessPairingContext()
        guard ctx.config.allowLan else {
            throw ConnektError(.invalidRequest, "LAN transport is disabled in transports")
        }
        guard ctx.config.pairingMethods.contains(.approval) else {
            throw ConnektError(.invalidRequest, "PairingMethod.approval is not enabled in pairing.methods")
        }
        let pairUrls = hub.urls.compactMap(toPairUrl)
        guard !pairUrls.isEmpty else {
            throw ConnektError(.invalidRequest, "Selected Hub has no reachable LAN URLs")
        }
        guard let key = ctx.pairings.signingKey(createIfMissing: true) else {
            throw ConnektError(.internalError, "Could not create client signing key")
        }
        let (ws, urlSession, seenTls) = try await openFirst(urls: pairUrls, expectedPin: nil, timeoutMs: 4_000)
        defer {
            ws.cancel(with: .normalClosure, reason: nil)
            urlSession.invalidateAndCancel()
        }
        if !hub.hubId.isEmpty && seenTls != hub.hubId {
            throw ConnektError(.internalError, "Hub certificate does not match discovered Hub ID")
        }
        try await sendJson(ws, baseHello(method: "approval", ctx: ctx, publicKey: key.enrollmentPublicKey))

        let commit = try await recvJson(ws, timeoutMs: 10_000)
        guard commit["type"] as? String == "pair_commit",
              let hubId = commit["pairing_hub_id"] as? String, hubId == seenTls,
              let commitH = commit["commit_h"] as? String, isHex(commitH, length: 64) else {
            throw ConnektError(.internalError, "Invalid approval commitment from Hub")
        }

        let nonceC = CpaceX25519.encodeHex(try randomBytes(32))
        let signature = try key.signMessage("Connekt approval v1\n\(seenTls)\n\(commitH)\n\(nonceC)")
        try await sendJson(ws, [
            "type": "pair_prove",
            "nonce_c": nonceC,
            "signature": signature,
        ])

        let reveal = try await recvJson(ws, timeoutMs: 10_000)
        guard reveal["type"] as? String == "pair_reveal",
              let nonceH = reveal["nonce_h"] as? String, isHex(nonceH, length: 64) else {
            throw ConnektError(.internalError, "Invalid approval reveal from Hub")
        }
        let recomputed = SHA256.hash(data: Data(nonceH.utf8)).map { String(format: "%02x", $0) }.joined()
        guard CpaceX25519.constantTimeEquals(Array(recomputed.utf8), Array(commitH.utf8)) else {
            throw ConnektError(.internalError, "Hub commitment verification failed")
        }

        let sas = CpaceX25519.approvalSas(
            tlsSha256: seenTls,
            clientPublicKey: key.enrollmentPublicKey,
            nonceH: nonceH,
            nonceC: nonceC
        )
        onVerificationCode?(sas)

        let done = try await recvJson(ws, timeoutMs: max(5_000, min(timeoutMs, 120_000)))
        guard done["type"] as? String == "pair_complete" else {
            throw ConnektError(.internalError, "Unexpected approval completion message")
        }
        return try finalizeOffer(done: done, expectedTls: seenTls, session: session, method: .approval)
    }

    private static func pairWithQr(
        session: SessionManager,
        qr: ParsedQrPairing,
        timeoutMs: Int
    ) async throws -> PairedHub {
        let ctx = session.wirelessPairingContext()
        guard let key = ctx.pairings.signingKey(createIfMissing: true) else {
            throw ConnektError(.internalError, "Could not create client signing key")
        }
        var pairUrls = qr.urls.compactMap(toPairUrl)
        if pairUrls.isEmpty {
            let discovered = (try? await discoverHubs(session: session, timeoutMs: 2_000)) ?? []
            if let match = discovered.first(where: { $0.hubId == qr.hubId }) {
                pairUrls = match.urls.compactMap(toPairUrl)
            }
        }
        let openResult: (URLSessionWebSocketTask, URLSession, String)
        do {
            openResult = try await openFirst(urls: pairUrls, expectedPin: qr.hubId, timeoutMs: 4_000)
        } catch let firstErr {
            let discovered = (try? await discoverHubs(session: session, timeoutMs: 2_000)) ?? []
            let fallback = discovered.first(where: { $0.hubId == qr.hubId })?.urls.compactMap(toPairUrl)
                .filter { !pairUrls.contains($0) } ?? []
            guard !fallback.isEmpty else { throw firstErr }
            openResult = try await openFirst(urls: fallback, expectedPin: qr.hubId, timeoutMs: 4_000)
        }
        let (ws, urlSession, _) = openResult
        defer {
            ws.cancel(with: .normalClosure, reason: nil)
            urlSession.invalidateAndCancel()
        }
        var hello = baseHello(method: "qr", ctx: ctx, publicKey: key.enrollmentPublicKey)
        hello["secret"] = qr.secret
        try await sendJson(ws, hello)

        let stepTimeout = max(5_000, min(timeoutMs, 60_000))
        let challengeMsg = try await recvJson(ws, timeoutMs: stepTimeout)
        guard challengeMsg["type"] as? String == "pair_challenge",
              let hubId = challengeMsg["pairing_hub_id"] as? String, hubId == qr.hubId,
              let challenge = challengeMsg["challenge"] as? String, isHex(challenge, length: 64) else {
            throw ConnektError(.internalError, "Invalid QR pairing challenge")
        }
        let signature = try key.signMessage("Connekt wireless pairing v1\n\(hubId)\n\(challenge)")
        try await sendJson(ws, ["type": "pair_prove", "signature": signature])

        let done = try await recvJson(ws, timeoutMs: stepTimeout)
        guard done["type"] as? String == "pair_complete" else {
            throw ConnektError(.internalError, "Unexpected QR completion response")
        }
        return try finalizeOffer(done: done, expectedTls: qr.hubId, session: session, method: .code)
    }

    private static func pairWithShortCode(
        session: SessionManager,
        pin: String,
        target: DiscoveredHubInfo?,
        timeoutMs: Int
    ) async throws -> PairedHub {
        let candidates: [DiscoveredHubInfo]
        if let target {
            candidates = [target]
        } else {
            let active = try await discoverHubs(session: session, timeoutMs: 2_500)
                .filter { $0.supportsCode && !$0.urls.isEmpty }
            if active.isEmpty {
                throw ConnektError(.peerOffline, "No Hub on this network currently has an active pairing code")
            }
            if active.count > maxAutoCodeCandidates {
                throw ConnektError(.invalidRequest, "Too many Hubs (\(active.count)) have active pairing codes; select a target Hub")
            }
            candidates = active
        }
        var lastError: Error?
        for hub in candidates {
            do {
                return try await pairShortCodeWithHub(session: session, pin: pin, hub: hub, timeoutMs: timeoutMs)
            } catch let err as ConnektError {
                lastError = err
                let retryable = err.message.contains("INVALID_PAIRING_CODE") || err.message.contains("NO_ACTIVE_CODE")
                if target != nil || !retryable { throw err }
            } catch {
                lastError = error
                if target != nil { throw error }
            }
        }
        throw lastError ?? ConnektError(.invalidRequest, "Pairing code did not match any Hub")
    }

    private static func pairShortCodeWithHub(
        session: SessionManager,
        pin: String,
        hub: DiscoveredHubInfo,
        timeoutMs: Int
    ) async throws -> PairedHub {
        let ctx = session.wirelessPairingContext()
        guard let key = ctx.pairings.signingKey(createIfMissing: true) else {
            throw ConnektError(.internalError, "Could not create client signing key")
        }
        let pairUrls = hub.urls.compactMap(toPairUrl)
        guard !pairUrls.isEmpty else {
            throw ConnektError(.invalidRequest, "Target Hub has no reachable LAN URLs")
        }
        let (ws, urlSession, seenTls) = try await openFirst(urls: pairUrls, expectedPin: nil, timeoutMs: 4_000)
        defer {
            ws.cancel(with: .normalClosure, reason: nil)
            urlSession.invalidateAndCancel()
        }
        if !hub.hubId.isEmpty && seenTls != hub.hubId {
            throw ConnektError(.internalError, "Hub certificate does not match discovered Hub ID")
        }
        let clientNonce = CpaceX25519.encodeHex(try randomBytes(16))
        var hello = baseHello(method: "code", ctx: ctx, publicKey: key.enrollmentPublicKey)
        hello["client_nonce"] = clientNonce
        try await sendJson(ws, hello)

        let stepTimeout = max(5_000, min(timeoutMs, 60_000))
        let initMsg = try await recvJson(ws, timeoutMs: stepTimeout)
        guard initMsg["type"] as? String == "pair_pake_init",
              let hubId = initMsg["pairing_hub_id"] as? String, hubId == seenTls,
              let hubNonce = initMsg["hub_nonce"] as? String, isHex(hubNonce, length: 32),
              let ybHex = initMsg["pake_hub_pub"] as? String,
              let yb = CpaceX25519.decodeHex(ybHex, expectedBytes: 32),
              !CpaceX25519.isAllZero(yb) else {
            throw ConnektError(.internalError, "Invalid PAKE initialization from Hub")
        }

        let sid = CpaceX25519.computeSid(appId: ctx.config.appId ?? "", clientNonce: clientNonce, hubNonce: hubNonce)
        let sidHex = CpaceX25519.encodeHex(sid)
        let generator = CpaceX25519.deriveGenerator(code: pin, tlsSha256: seenTls, sid: sid)
        let yaScalar = try randomBytes(32)
        let ya = CpaceX25519.x25519(scalar: yaScalar, uBytes: generator)
        let sharedK = CpaceX25519.x25519(scalar: yaScalar, uBytes: yb)
        guard !CpaceX25519.isAllZero(ya), !CpaceX25519.isAllZero(sharedK) else {
            throw ConnektError(.internalError, "PAKE key exchange failed")
        }
        let isk = CpaceX25519.deriveIsk(
            sharedK: sharedK,
            ya: ya,
            yb: yb,
            tlsSha256: seenTls,
            sid: sid,
            clientPublicKey: key.enrollmentPublicKey
        )
        let clientMacHex = CpaceX25519.encodeHex(CpaceX25519.confirmMac(isk: isk, label: "client-confirm"))
        let expectedHubMac = CpaceX25519.confirmMac(isk: isk, label: "hub-confirm")
        let signature = try key.signMessage("Connekt wireless pairing v1\n\(seenTls)\n\(sidHex)\n\(clientMacHex)")

        try await sendJson(ws, [
            "type": "pair_pake_finish",
            "pake_client_pub": CpaceX25519.encodeHex(ya),
            "client_mac": clientMacHex,
            "signature": signature,
        ])

        let done = try await recvJson(ws, timeoutMs: stepTimeout)
        guard done["type"] as? String == "pair_complete",
              let hubMacHex = done["hub_mac"] as? String,
              let hubMac = CpaceX25519.decodeHex(hubMacHex, expectedBytes: 32),
              CpaceX25519.constantTimeEquals(hubMac, expectedHubMac) else {
            throw ConnektError(.internalError, "Hub PAKE key confirmation failed")
        }
        return try finalizeOffer(done: done, expectedTls: seenTls, session: session, method: .code)
    }

    private static func finalizeOffer(
        done: [String: Any],
        expectedTls: String,
        session: SessionManager,
        method: PairingMethod
    ) throws -> PairedHub {
        guard let rawPairing = done["pairing"],
              let rawData = try? JSONSerialization.data(withJSONObject: rawPairing),
              let pairing = try? JSONDecoder().decode(HubPairing.self, from: rawData),
              pairing.valid,
              pairing.hubId == expectedTls,
              pairing.tlsSHA256 == expectedTls else {
            throw ConnektError(.internalError, "Malformed or mismatched pairing offer from Hub")
        }
        session.notifyWirelessPaired(pairing)
        return PairedHub(hubId: pairing.hubId, urls: pairing.urls, method: method)
    }

    private static func baseHello(
        method: String,
        ctx: SessionManager.WirelessPairingContext,
        publicKey: String
    ) -> [String: Any] {
        var dict: [String: Any] = [
            "type": "pair_hello",
            "version": 1,
            "method": method,
            "peer_id": ctx.peerId,
            "device_id": ctx.deviceId,
            "package_name": ctx.packageName,
            "app_name": ctx.appName,
            "process_name": ctx.processName,
            "platform": ctx.platform,
            "model": ctx.model,
            "pairing_public_key": publicKey,
        ]
        if let appId = ctx.config.appId, !appId.isEmpty {
            dict["app_id"] = appId
        }
        return dict
    }

    private static func openFirst(
        urls: [URL],
        expectedPin: String?,
        timeoutMs: Int
    ) async throws -> (URLSessionWebSocketTask, URLSession, String) {
        var lastErr: Error?
        for url in urls {
            do {
                return try await PairingWebSocketDelegate.open(url: url, expectedPin: expectedPin, timeoutMs: timeoutMs)
            } catch let err as ConnektError where err.code == .invalidRequest {
                throw err
            } catch {
                lastErr = error
            }
        }
        throw lastErr ?? ConnektError(.peerOffline, "Could not connect to Hub pairing endpoint")
    }

    private static func sendJson(_ ws: URLSessionWebSocketTask, _ obj: [String: Any]) async throws {
        let data = try JSONSerialization.data(withJSONObject: obj)
        guard let text = String(data: data, encoding: .utf8) else {
            throw ConnektError(.internalError, "Failed to encode pairing message")
        }
        try await ws.send(.string(text))
    }

    private static func recvJson(_ ws: URLSessionWebSocketTask, timeoutMs: Int) async throws -> [String: Any] {
        let msg: URLSessionWebSocketTask.Message = try await withThrowingTaskGroup(of: URLSessionWebSocketTask.Message.self) { group in
            group.addTask { try await ws.receive() }
            group.addTask {
                try await Task.sleep(nanoseconds: UInt64(timeoutMs) * 1_000_000)
                throw ConnektError(.timeout, "Timed out waiting for Hub pairing reply")
            }
            let first = try await group.next()!
            group.cancelAll()
            return first
        }
        let text: String
        switch msg {
        case .string(let s): text = s
        case .data(let d): text = String(data: d, encoding: .utf8) ?? ""
        @unknown default: throw ConnektError(.internalError, "Unexpected WebSocket message")
        }
        guard let data = text.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw ConnektError(.internalError, "Malformed JSON from Hub during pairing")
        }
        if obj["type"] as? String == "pair_error" {
            let errCode = obj["code"] as? String ?? "INTERNAL_ERROR"
            let errMsg = obj["message"] as? String ?? "Wireless pairing failed"
            let mapped: ErrorCode
            switch errCode {
            case "APP_ID_MISMATCH", "INVALID_REQUEST", "INVALID_PAIRING_CODE", "NO_ACTIVE_CODE", "PAIRING_DISABLED":
                mapped = .invalidRequest
            case "PAIRING_TIMEOUT":
                mapped = .timeout
            case "PAIRING_REJECTED", "PAIRING_COOLDOWN":
                mapped = .permissionDenied
            default:
                mapped = .internalError
            }
            throw ConnektError(mapped, "\(errCode): \(errMsg)")
        }
        return obj
    }

    private static func randomBytes(_ count: Int) throws -> [UInt8] {
        var bytes = [UInt8](repeating: 0, count: count)
        guard SecRandomCopyBytes(kSecRandomDefault, count, &bytes) == errSecSuccess else {
            throw ConnektError(.internalError, "Random number generator unavailable")
        }
        return bytes
    }

    private static func isHex(_ str: String, length: Int) -> Bool {
        str.utf8.count == length && str.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }
}
