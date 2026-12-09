import CryptoKit
import Foundation

/// Zero-dependency constant-time CPace-X25519 PAKE matching Rust `cpace.rs` byte-for-byte.
/// Uses TweetNaCl-style 16-limb 16-bit signed Int64 arithmetic mod 2^255 - 19.
internal enum CpaceX25519 {
    private static let feA: [Int64] = [27910, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    private static let feA24: [Int64] = [56129, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    private static let feZero: [Int64] = Array(repeating: 0, count: 16)
    private static let feOne: [Int64] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    private static let pMinus1: [UInt8] = [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
    ]

    private static func carry(_ o: inout [Int64]) {
        for i in 0..<16 {
            o[i] += 1 << 16
            let c = o[i] >> 16
            if i < 15 {
                o[i + 1] += c - 1
            } else {
                o[0] += 38 * (c - 1)
            }
            o[i] -= c << 16
        }
    }

    private static func cswap(_ p: inout [Int64], _ q: inout [Int64], _ b: Int64) {
        let mask = ~(b &- 1)
        for i in 0..<16 {
            let t = mask & (p[i] ^ q[i])
            p[i] ^= t
            q[i] ^= t
        }
    }

    private static func add(_ a: [Int64], _ b: [Int64]) -> [Int64] {
        var o = [Int64](repeating: 0, count: 16)
        for i in 0..<16 { o[i] = a[i] + b[i] }
        return o
    }

    private static func sub(_ a: [Int64], _ b: [Int64]) -> [Int64] {
        var o = [Int64](repeating: 0, count: 16)
        for i in 0..<16 { o[i] = a[i] - b[i] }
        return o
    }

    private static func neg(_ a: [Int64]) -> [Int64] {
        sub(feZero, a)
    }

    private static func mul(_ a: [Int64], _ b: [Int64]) -> [Int64] {
        var t = [Int64](repeating: 0, count: 31)
        for i in 0..<16 {
            for j in 0..<16 {
                t[i + j] += a[i] * b[j]
            }
        }
        for i in 0..<15 {
            t[i] += 38 * t[i + 16]
        }
        var o = Array(t[0..<16])
        carry(&o)
        carry(&o)
        return o
    }

    private static func sq(_ a: [Int64]) -> [Int64] {
        mul(a, a)
    }

    private static func inv(_ i: [Int64]) -> [Int64] {
        var c = i
        for a in stride(from: 253, through: 0, by: -1) {
            c = sq(c)
            if a != 2 && a != 4 {
                c = mul(c, i)
            }
        }
        return c
    }

    private static func legendre(_ i: [Int64]) -> [Int64] {
        var c = i
        for a in stride(from: 252, through: 0, by: -1) {
            c = sq(c)
            if a != 0 && a != 3 {
                c = mul(c, i)
            }
        }
        return c
    }

    private static func unpack(_ n: [UInt8]) -> [Int64] {
        var o = [Int64](repeating: 0, count: 16)
        for i in 0..<16 {
            o[i] = Int64(n[2 * i]) + (Int64(n[2 * i + 1]) << 8)
        }
        o[15] &= 0x7fff
        return o
    }

    private static func pack(_ n: [Int64]) -> [UInt8] {
        var t = n
        carry(&t)
        carry(&t)
        carry(&t)
        var m = [Int64](repeating: 0, count: 16)
        for _ in 0..<2 {
            m[0] = t[0] - 0xffed
            for i in 1..<15 {
                m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1)
                m[i - 1] &= 0xffff
            }
            m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1)
            let b = (m[15] >> 16) & 1
            m[14] &= 0xffff
            cswap(&t, &m, 1 - b)
        }
        var o = [UInt8](repeating: 0, count: 32)
        for i in 0..<16 {
            o[2 * i] = UInt8(t[i] & 0xff)
            o[2 * i + 1] = UInt8((t[i] >> 8) & 0xff)
        }
        return o
    }

    static func x25519(scalar: [UInt8], uBytes: [UInt8]) -> [UInt8] {
        precondition(scalar.count == 32 && uBytes.count == 32)
        var k = scalar
        k[0] &= 248
        k[31] &= 127
        k[31] |= 64

        let x1 = unpack(uBytes)
        var x2 = feOne
        var z2 = feZero
        var x3 = x1
        var z3 = feOne
        var swap: Int64 = 0

        for t in stride(from: 254, through: 0, by: -1) {
            let kt = Int64((k[t >> 3] >> (t & 7)) & 1)
            swap ^= kt
            cswap(&x2, &x3, swap)
            cswap(&z2, &z3, swap)
            swap = kt

            let a = add(x2, z2)
            let aa = sq(a)
            let b = sub(x2, z2)
            let bb = sq(b)
            let e = sub(aa, bb)
            let c = add(x3, z3)
            let d = sub(x3, z3)
            let da = mul(d, a)
            let cb = mul(c, b)
            x3 = sq(add(da, cb))
            z3 = mul(x1, sq(sub(da, cb)))
            x2 = mul(aa, bb)
            z2 = mul(e, add(aa, mul(feA24, e)))
        }
        cswap(&x2, &x3, swap)
        cswap(&z2, &z3, swap)
        return pack(mul(x2, inv(z2)))
    }

    static func elligator2(_ seed: [UInt8]) -> [UInt8] {
        precondition(seed.count == 32)
        let r = unpack(seed)
        let r2 = sq(r)
        let twoR2 = add(r2, r2)
        let denom = add(feOne, twoR2)
        var u1 = mul(neg(feA), inv(denom))
        let u1Sq = sq(u1)
        let gx1 = add(add(mul(u1Sq, u1), mul(feA, u1Sq)), u1)
        let leg = pack(legendre(gx1))
        let isNonSquare: Int64 = constantTimeEquals(leg, pMinus1) ? 1 : 0
        var u2 = sub(neg(u1), feA)
        cswap(&u1, &u2, isNonSquare)
        return pack(u1)
    }

    static func constantTimeEquals(_ a: [UInt8], _ b: [UInt8]) -> Bool {
        guard a.count == b.count else { return false }
        var diff: UInt8 = 0
        for i in 0..<a.count { diff |= a[i] ^ b[i] }
        return diff == 0
    }

    static func isAllZero(_ bytes: [UInt8]) -> Bool {
        var acc: UInt8 = 0
        for b in bytes { acc |= b }
        return acc == 0
    }

    static func computeSid(appId: String, clientNonce: String, hubNonce: String) -> [UInt8] {
        let input = "Connekt CPace sid v1\n\(appId)\n\(clientNonce)\n\(hubNonce)"
        return Array(SHA256.hash(data: Data(input.utf8)))
    }

    static func deriveGenerator(code: String, tlsSha256: String, sid: [UInt8]) -> [UInt8] {
        let input = "Connekt CPace255 v1\n\(code)\n\(tlsSha256)\n\(encodeHex(sid))"
        let digest = Array(SHA512.hash(data: Data(input.utf8)))
        return elligator2(Array(digest[0..<32]))
    }

    static func deriveIsk(
        sharedK: [UInt8],
        ya: [UInt8],
        yb: [UInt8],
        tlsSha256: String,
        sid: [UInt8],
        clientPublicKey: String
    ) -> [UInt8] {
        var hasher = SHA256()
        hasher.update(data: Data("Connekt CPace ISK v1\n".utf8))
        hasher.update(data: Data(sharedK))
        hasher.update(data: Data(ya))
        hasher.update(data: Data(yb))
        hasher.update(data: Data(tlsSha256.utf8))
        hasher.update(data: Data(sid))
        hasher.update(data: Data(clientPublicKey.utf8))
        return Array(hasher.finalize())
    }

    static func confirmMac(isk: [UInt8], label: String) -> [UInt8] {
        let mac = HMAC<SHA256>.authenticationCode(
            for: Data(label.utf8),
            using: SymmetricKey(data: Data(isk))
        )
        return Array(mac)
    }

    static func approvalSas(
        tlsSha256: String,
        clientPublicKey: String,
        nonceH: String,
        nonceC: String
    ) -> String {
        let input = "Connekt SAS v1\n\(tlsSha256)\n\(clientPublicKey)\n\(nonceH)\n\(nonceC)"
        let d = Array(SHA256.hash(data: Data(input.utf8)))
        let raw = (UInt32(d[0]) << 24) | (UInt32(d[1]) << 16) | (UInt32(d[2]) << 8) | UInt32(d[3])
        return String(format: "%06u", raw % 1_000_000)
    }

    static func encodeHex(_ bytes: [UInt8]) -> String {
        bytes.map { String(format: "%02x", $0) }.joined()
    }

    static func decodeHex(_ hex: String, expectedBytes: Int) -> [UInt8]? {
        let chars = Array(hex.utf8)
        guard chars.count == expectedBytes * 2 else { return nil }
        var out = [UInt8](repeating: 0, count: expectedBytes)
        for i in 0..<expectedBytes {
            guard let hi = hexVal(chars[2 * i]), let lo = hexVal(chars[2 * i + 1]) else { return nil }
            out[i] = (hi << 4) | lo
        }
        return out
    }

    private static func hexVal(_ c: UInt8) -> UInt8? {
        switch c {
        case 48...57: return c - 48
        case 97...102: return c - 87
        case 65...70: return c - 55
        default: return nil
        }
    }
}
