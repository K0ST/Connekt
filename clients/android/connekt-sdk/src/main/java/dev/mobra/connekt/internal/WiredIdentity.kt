package dev.mobra.connekt.internal

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.RandomAccessFile
import java.math.BigInteger
import java.security.KeyFactory
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.security.spec.X509EncodedKeySpec

/** Per-installation signing key. Used only during physical USB enrollment. */
internal class WiredIdentity private constructor(private val keys: KeyPair) {
    val publicKey: String = (keys.public as ECPublicKey).w.let { point ->
        fun coordinate(number: BigInteger) = number.toString(16).padStart(64, '0')
        "04" + coordinate(point.affineX) + coordinate(point.affineY)
    }

    fun sign(hub: String, challenge: String): String {
        require(hex256.matches(hub) && hex256.matches(challenge)) { "Invalid Hub pairing challenge" }
        return signMessage("Connekt USB pairing v1\n$hub\n$challenge")
    }

    fun signMessage(message: String): String {
        return Signature.getInstance("SHA256withECDSA").run {
            initSign(keys.private)
            update(message.toByteArray(Charsets.UTF_8))
            sign().hex()
        }
    }

    companion object {
        private val hex256 = Regex("[0-9a-f]{64}")
        private fun ByteArray.hex(): String = joinToString("") { "%02x".format(it) }
        private fun String.bytes(): ByteArray {
            require(length % 2 == 0 && length <= 2048)
            return chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        }

        fun exists(pairFile: File): Boolean = if (Build.VERSION.SDK_INT >= 23) {
            KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.containsAlias(pairFile.name)
        } else {
            File(pairFile.parentFile, pairFile.name + ".key").isFile
        }

        fun open(pairFile: File): WiredIdentity {
            val lock = File(pairFile.parentFile, pairFile.name + ".keylock")
            return RandomAccessFile(lock, "rw").use { file ->
                file.channel.lock().use {
                    val keys = if (Build.VERSION.SDK_INT >= 23) androidKey(pairFile.name) else fileKey(pairFile)
                    WiredIdentity(keys)
                }
            }
        }

        @android.annotation.TargetApi(23)
        private fun androidKey(alias: String): KeyPair {
            val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            val existing = store.getEntry(alias, null) as? KeyStore.PrivateKeyEntry
            if (existing != null) return KeyPair(existing.certificate.publicKey, existing.privateKey)
            val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .build()
            return KeyPairGenerator.getInstance("EC", "AndroidKeyStore").run { initialize(spec); generateKeyPair() }
        }

        // Android 5.x has no portable EC signing key generation in AndroidKeyStore.
        private fun fileKey(pairFile: File): KeyPair {
            val path = File(pairFile.parentFile, pairFile.name + ".key")
            if (path.exists()) {
                val obj = JSONObject(path.readText())
                val factory = KeyFactory.getInstance("EC")
                return KeyPair(
                    factory.generatePublic(X509EncodedKeySpec(obj.getString("public").bytes())),
                    factory.generatePrivate(PKCS8EncodedKeySpec(obj.getString("private").bytes())),
                )
            }
            val pair = KeyPairGenerator.getInstance("EC").run {
                initialize(ECGenParameterSpec("secp256r1")); generateKeyPair()
            }
            val payload = JSONObject().put("public", pair.public.encoded.hex()).put("private", pair.private.encoded.hex())
            val temp = File.createTempFile("signing-", ".tmp", path.parentFile)
            try {
                FileOutputStream(temp).use { out -> out.write(payload.toString().toByteArray(Charsets.UTF_8)); out.fd.sync() }
                if (!temp.renameTo(path)) throw IOException("Cannot save USB identity")
            } finally {
                temp.delete()
            }
            return pair
        }
    }
}
