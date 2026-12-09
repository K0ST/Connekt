package dev.mobra.connekt.internal

import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Zero-dependency constant-time CPace-X25519 PAKE matching Rust `cpace.rs` byte-for-byte.
 * Uses TweetNaCl-style 16-limb 16-bit signed Long arithmetic mod 2^255 - 19.
 */
internal object CpaceX25519 {
    private val FE_A = longArrayOf(27910, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    private val FE_A24 = longArrayOf(56129, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    private val FE_ZERO = LongArray(16)
    private val FE_ONE = longArrayOf(1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    private val P_MINUS_1 = byteArrayOf(
        0xec.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte(),
        0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0x7f.toByte(),
    )

    private fun carry(o: LongArray) {
        for (i in 0 until 16) {
            o[i] += 1L shl 16
            val c = o[i] shr 16
            if (i < 15) {
                o[i + 1] += c - 1L
            } else {
                o[0] += 38L * (c - 1L)
            }
            o[i] -= c shl 16
        }
    }

    private fun cswap(p: LongArray, q: LongArray, b: Long) {
        val mask = (b - 1L).inv()
        for (i in 0 until 16) {
            val t = mask and (p[i] xor q[i])
            p[i] = p[i] xor t
            q[i] = q[i] xor t
        }
    }

    private fun add(a: LongArray, b: LongArray): LongArray = LongArray(16) { a[it] + b[it] }
    private fun sub(a: LongArray, b: LongArray): LongArray = LongArray(16) { a[it] - b[it] }
    private fun neg(a: LongArray): LongArray = sub(FE_ZERO, a)

    private fun mul(a: LongArray, b: LongArray): LongArray {
        val t = LongArray(31)
        for (i in 0 until 16) {
            for (j in 0 until 16) {
                t[i + j] += a[i] * b[j]
            }
        }
        for (i in 0 until 15) {
            t[i] += 38L * t[i + 16]
        }
        val o = LongArray(16) { t[it] }
        carry(o)
        carry(o)
        return o
    }

    private fun sq(a: LongArray): LongArray = mul(a, a)

    private fun inv(i: LongArray): LongArray {
        var c = i.copyOf()
        for (a in 253 downTo 0) {
            c = sq(c)
            if (a != 2 && a != 4) {
                c = mul(c, i)
            }
        }
        return c
    }

    private fun legendre(i: LongArray): LongArray {
        var c = i.copyOf()
        for (a in 252 downTo 0) {
            c = sq(c)
            if (a != 0 && a != 3) {
                c = mul(c, i)
            }
        }
        return c
    }

    private fun unpack(n: ByteArray): LongArray {
        val o = LongArray(16) { i ->
            (n[2 * i].toLong() and 0xffL) + ((n[2 * i + 1].toLong() and 0xffL) shl 8)
        }
        o[15] = o[15] and 0x7fffL
        return o
    }

    private fun pack(n: LongArray): ByteArray {
        val t = n.copyOf()
        carry(t)
        carry(t)
        carry(t)
        val m = LongArray(16)
        repeat(2) {
            m[0] = t[0] - 0xffedL
            for (i in 1 until 15) {
                m[i] = t[i] - 0xffffL - ((m[i - 1] shr 16) and 1L)
                m[i - 1] = m[i - 1] and 0xffffL
            }
            m[15] = t[15] - 0x7fffL - ((m[14] shr 16) and 1L)
            val b = (m[15] shr 16) and 1L
            m[14] = m[14] and 0xffffL
            cswap(t, m, 1L - b)
        }
        val o = ByteArray(32)
        for (i in 0 until 16) {
            o[2 * i] = (t[i] and 0xffL).toByte()
            o[2 * i + 1] = ((t[i] shr 8) and 0xffL).toByte()
        }
        return o
    }

    fun x25519(scalar: ByteArray, uBytes: ByteArray): ByteArray {
        require(scalar.size == 32 && uBytes.size == 32)
        val k = scalar.copyOf()
        k[0] = (k[0].toInt() and 248).toByte()
        k[31] = ((k[31].toInt() and 127) or 64).toByte()

        val x1 = unpack(uBytes)
        var x2 = FE_ONE.copyOf()
        var z2 = FE_ZERO.copyOf()
        var x3 = x1.copyOf()
        var z3 = FE_ONE.copyOf()
        var swap = 0L

        for (t in 254 downTo 0) {
            val kt = ((k[t shr 3].toInt() ushr (t and 7)) and 1).toLong()
            swap = swap xor kt
            cswap(x2, x3, swap)
            cswap(z2, z3, swap)
            swap = kt

            val a = add(x2, z2)
            val aa = sq(a)
            val b = sub(x2, z2)
            val bb = sq(b)
            val e = sub(aa, bb)
            val c = add(x3, z3)
            val d = sub(x3, z3)
            val da = mul(d, a)
            val cb = mul(c, b)
            x3 = sq(add(da, cb))
            z3 = mul(x1, sq(sub(da, cb)))
            x2 = mul(aa, bb)
            z2 = mul(e, add(aa, mul(FE_A24, e)))
        }
        cswap(x2, x3, swap)
        cswap(z2, z3, swap)
        return pack(mul(x2, inv(z2)))
    }

    fun elligator2(seed: ByteArray): ByteArray {
        require(seed.size == 32)
        val r = unpack(seed)
        val r2 = sq(r)
        val twoR2 = add(r2, r2)
        val denom = add(FE_ONE, twoR2)
        val u1 = mul(neg(FE_A), inv(denom))
        val u1Sq = sq(u1)
        val gx1 = add(add(mul(u1Sq, u1), mul(FE_A, u1Sq)), u1)
        val leg = pack(legendre(gx1))
        val isNonSquare = if (constantTimeEquals(leg, P_MINUS_1)) 1L else 0L
        val u2 = sub(neg(u1), FE_A)
        cswap(u1, u2, isNonSquare)
        return pack(u1)
    }

    fun constantTimeEquals(a: ByteArray, b: ByteArray): Boolean {
        if (a.size != b.size) return false
        var diff = 0
        for (i in a.indices) {
            diff = diff or (a[i].toInt() xor b[i].toInt())
        }
        return diff == 0
    }

    fun isAllZero(bytes: ByteArray): Boolean {
        var acc = 0
        for (b in bytes) acc = acc or (b.toInt() and 0xff)
        return acc == 0
    }

    fun computeSid(appId: String, clientNonce: String, hubNonce: String): ByteArray {
        val md = MessageDigest.getInstance("SHA-256")
        md.update("Connekt CPace sid v1\n$appId\n$clientNonce\n$hubNonce".toByteArray(Charsets.UTF_8))
        return md.digest()
    }

    fun deriveGenerator(code: String, tlsSha256: String, sid: ByteArray): ByteArray {
        val md = MessageDigest.getInstance("SHA-512")
        md.update("Connekt CPace255 v1\n$code\n$tlsSha256\n${encodeHex(sid)}".toByteArray(Charsets.UTF_8))
        val digest = md.digest()
        return elligator2(digest.copyOfRange(0, 32))
    }

    fun deriveIsk(
        sharedK: ByteArray,
        ya: ByteArray,
        yb: ByteArray,
        tlsSha256: String,
        sid: ByteArray,
        clientPublicKey: String,
    ): ByteArray {
        val md = MessageDigest.getInstance("SHA-256")
        md.update("Connekt CPace ISK v1\n".toByteArray(Charsets.UTF_8))
        md.update(sharedK)
        md.update(ya)
        md.update(yb)
        md.update(tlsSha256.toByteArray(Charsets.UTF_8))
        md.update(sid)
        md.update(clientPublicKey.toByteArray(Charsets.UTF_8))
        return md.digest()
    }

    fun confirmMac(isk: ByteArray, label: String): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(isk, "HmacSHA256"))
        return mac.doFinal(label.toByteArray(Charsets.UTF_8))
    }

    fun approvalSas(
        tlsSha256: String,
        clientPublicKey: String,
        nonceH: String,
        nonceC: String,
    ): String {
        val md = MessageDigest.getInstance("SHA-256")
        md.update("Connekt SAS v1\n$tlsSha256\n$clientPublicKey\n$nonceH\n$nonceC".toByteArray(Charsets.UTF_8))
        val d = md.digest()
        val raw = ((d[0].toLong() and 0xffL) shl 24) or
            ((d[1].toLong() and 0xffL) shl 16) or
            ((d[2].toLong() and 0xffL) shl 8) or
            (d[3].toLong() and 0xffL)
        return "%06d".format(raw % 1_000_000L)
    }

    fun encodeHex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }

    fun decodeHex(hex: String, expectedBytes: Int): ByteArray? {
        if (hex.length != expectedBytes * 2) return null
        val out = ByteArray(expectedBytes)
        for (i in 0 until expectedBytes) {
            val hi = Character.digit(hex[2 * i], 16)
            val lo = Character.digit(hex[2 * i + 1], 16)
            if (hi < 0 || lo < 0) return null
            out[i] = ((hi shl 4) or lo).toByte()
        }
        return out
    }
}
