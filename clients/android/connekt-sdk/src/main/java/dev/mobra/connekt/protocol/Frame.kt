package dev.mobra.connekt.protocol

import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import java.io.EOFException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

internal object ProtocolConstants {
    val MAGIC: ByteArray = byteArrayOf(0x43, 0x4B) // "CK"
    const val VERSION: Int = 1
    const val FIXED_HEADER_LEN: Int = 19
    const val SEQ_FIELD_LEN: Int = 8
    const val MAX_HEADER_LEN: Int = 0xFFFF
    const val DEFAULT_MAX_PAYLOAD_LEN: Int = 16 * 1024 * 1024
    const val FLAG_IS_ERROR: Int = 0x01
    const val FLAG_HAS_SEQ: Int = 0x02
    const val CAP_RELIABLE_FAILOVER: String = "reliable_failover"
    const val CAP_CONNECTION_POLICY: String = "connection_policy_v1"
    const val CAP_PARALLEL_LINKS: String = "parallel_links_v1"
    const val CAP_MULTIPATH_V1: String = "multipath_v1"
    const val CAP_PEER_LIST_PAYLOAD_V1: String = "peer_list_payload_v1"
    const val PEER_PC: String = "pc"
    const val PEER_BROADCAST: String = "*"
}

internal enum class FrameType(val code: Int) {
    HELLO(0x01),
    HELLO_ACK(0x02),
    PING(0x03),
    PONG(0x04),
    PEER_LIST(0x05),
    ACK(0x06),
    DATA(0x10),
    REQ(0x11),
    RESP(0x12),
    STREAM_OPEN(0x20),
    STREAM_CHUNK(0x21),
    STREAM_CLOSE(0x22);

    companion object {
        fun fromCode(code: Int): FrameType {
            return entries.firstOrNull { it.code == code }
                ?: throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Unknown frame type: 0x${code.toString(16)}",
                )
        }
    }
}

/**
 * Wire protocol frame (19-byte Big-Endian fixed header + optional 8-byte seq + UTF-8 JSON header + raw payload).
 */
internal data class Frame(
    val type: FrameType,
    val version: Int = ProtocolConstants.VERSION,
    val flags: Int = 0,
    val reqId: Int = 0,
    val streamId: Int = 0,
    val seq: Long = 0L,
    val header: ByteArray = ByteArray(0),
    val payload: ByteArray = ByteArray(0),
) {
    // Local receive metadata survives in-memory reordering and is never encoded on the wire.
    internal var receivedGroup: String? = null

    val isError: Boolean
        get() = (flags and ProtocolConstants.FLAG_IS_ERROR) != 0

    val hasSeq: Boolean
        get() = (flags and ProtocolConstants.FLAG_HAS_SEQ) != 0 || seq > 0L

    val isReliableBusinessFrame: Boolean
        get() = when (type) {
            FrameType.DATA,
            FrameType.REQ,
            FrameType.RESP,
            FrameType.STREAM_OPEN,
            FrameType.STREAM_CHUNK,
            FrameType.STREAM_CLOSE -> true
            else -> false
        }

    fun withSeq(nextSeq: Long): Frame {
        val nextFlags = if (nextSeq > 0L) {
            flags or ProtocolConstants.FLAG_HAS_SEQ
        } else {
            flags and ProtocolConstants.FLAG_HAS_SEQ.inv()
        }
        return copy(flags = nextFlags, seq = nextSeq)
    }

    fun ackSeq(): Long? {
        if (type != FrameType.ACK || payload.size != ProtocolConstants.SEQ_FIELD_LEN) return null
        return ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN).long
    }

    fun headerAsString(): String = header.toString(Charsets.UTF_8)

    fun validateLimits(maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN) {
        if (header.size > ProtocolConstants.MAX_HEADER_LEN) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Header length ${header.size} exceeds ${ProtocolConstants.MAX_HEADER_LEN}",
            )
        }
        if (payload.size > maxPayloadLen) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Payload length ${payload.size} exceeds max $maxPayloadLen",
            )
        }
    }

    fun encode(maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN): ByteArray {
        validateLimits(maxPayloadLen)

        val includeSeq = hasSeq
        val wireFlags = if (includeSeq) (flags or ProtocolConstants.FLAG_HAS_SEQ) else flags
        val seqExtra = if (includeSeq) ProtocolConstants.SEQ_FIELD_LEN else 0
        val totalLen = ProtocolConstants.FIXED_HEADER_LEN + seqExtra + header.size + payload.size
        val buf = ByteBuffer.allocate(totalLen).order(ByteOrder.BIG_ENDIAN)
        buf.put(ProtocolConstants.MAGIC)
        buf.put(version.toByte())
        buf.put(type.code.toByte())
        buf.put(wireFlags.toByte())
        buf.putInt(reqId)
        buf.putInt(streamId)
        buf.putShort(header.size.toShort())
        buf.putInt(payload.size)
        if (includeSeq) buf.putLong(seq)
        if (header.isNotEmpty()) buf.put(header)
        if (payload.isNotEmpty()) buf.put(payload)
        return buf.array()
    }

    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is Frame) return false
        return version == other.version &&
            type == other.type &&
            flags == other.flags &&
            reqId == other.reqId &&
            streamId == other.streamId &&
            seq == other.seq &&
            header.contentEquals(other.header) &&
            payload.contentEquals(other.payload)
    }

    override fun hashCode(): Int {
        var result = version
        result = 31 * result + type.hashCode()
        result = 31 * result + flags
        result = 31 * result + reqId
        result = 31 * result + streamId
        result = 31 * result + seq.hashCode()
        result = 31 * result + header.contentHashCode()
        result = 31 * result + payload.contentHashCode()
        return result
    }

    companion object {
        fun ack(ackSeq: Long, streamId: Int = 0): Frame {
            val payload = ByteBuffer.allocate(ProtocolConstants.SEQ_FIELD_LEN)
                .order(ByteOrder.BIG_ENDIAN)
                .putLong(ackSeq)
                .array()
            return Frame(type = FrameType.ACK, streamId = streamId, payload = payload)
        }

        fun withJsonHeader(
            type: FrameType,
            jsonHeader: String,
            payload: ByteArray = ByteArray(0),
            reqId: Int = 0,
            streamId: Int = 0,
            flags: Int = 0,
        ): Frame = Frame(
            type = type,
            flags = flags,
            reqId = reqId,
            streamId = streamId,
            header = jsonHeader.toByteArray(Charsets.UTF_8),
            payload = if (payload.isEmpty()) ByteArray(0) else payload.copyOf(),
        )

        /** Takes ownership of a chunk already copied by OutboundStream. */
        fun streamChunk(streamId: Int, payload: ByteArray): Frame = Frame(
            type = FrameType.STREAM_CHUNK,
            streamId = streamId,
            payload = payload,
        )

        fun decode(
            data: ByteArray,
            maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN,
        ): Frame {
            if (data.size < ProtocolConstants.FIXED_HEADER_LEN) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Frame too short: ${data.size} < ${ProtocolConstants.FIXED_HEADER_LEN}",
                )
            }
            val parsed = parseFixedHeader(data, maxPayloadLen)
            val includeSeq = (parsed.flags and ProtocolConstants.FLAG_HAS_SEQ) != 0
            val seqExtra = if (includeSeq) ProtocolConstants.SEQ_FIELD_LEN else 0
            val expectedLen =
                ProtocolConstants.FIXED_HEADER_LEN + seqExtra + parsed.headerLen + parsed.payloadLen
            if (data.size != expectedLen) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Frame length mismatch: got ${data.size}, expected $expectedLen",
                )
            }
            val seqVal = if (includeSeq) {
                ByteBuffer.wrap(data, ProtocolConstants.FIXED_HEADER_LEN, ProtocolConstants.SEQ_FIELD_LEN)
                    .order(ByteOrder.BIG_ENDIAN)
                    .long
            } else {
                0L
            }
            val headerStart = ProtocolConstants.FIXED_HEADER_LEN + seqExtra
            val headerEnd = headerStart + parsed.headerLen
            val headerBytes = data.copyOfRange(headerStart, headerEnd)
            val payloadBytes = data.copyOfRange(headerEnd, expectedLen)
            return Frame(
                type = parsed.type,
                version = parsed.version,
                flags = parsed.flags,
                reqId = parsed.reqId,
                streamId = parsed.streamId,
                seq = seqVal,
                header = headerBytes,
                payload = payloadBytes,
            )
        }

        /**
         * Reads a single frame from [input]. Returns `null` on clean EOF at a frame boundary.
         */
        fun readFrom(
            input: InputStream,
            maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN,
        ): Frame? {
            val fixedBuf = ByteArray(ProtocolConstants.FIXED_HEADER_LEN)
            var offset = 0
            while (offset < fixedBuf.size) {
                val n = input.read(fixedBuf, offset, fixedBuf.size - offset)
                if (n < 0) {
                    if (offset == 0) return null
                    throw EOFException("Truncated frame header ($offset/${fixedBuf.size})")
                }
                offset += n
            }

            val parsed = parseFixedHeader(fixedBuf, maxPayloadLen)
            val seqVal = if ((parsed.flags and ProtocolConstants.FLAG_HAS_SEQ) != 0) {
                val seqBuf = ByteArray(ProtocolConstants.SEQ_FIELD_LEN)
                readFully(input, seqBuf)
                ByteBuffer.wrap(seqBuf).order(ByteOrder.BIG_ENDIAN).long
            } else {
                0L
            }
            val headerBytes = ByteArray(parsed.headerLen)
            if (parsed.headerLen > 0) readFully(input, headerBytes)

            val payloadBytes = ByteArray(parsed.payloadLen)
            if (parsed.payloadLen > 0) readFully(input, payloadBytes)

            return Frame(
                type = parsed.type,
                version = parsed.version,
                flags = parsed.flags,
                reqId = parsed.reqId,
                streamId = parsed.streamId,
                seq = seqVal,
                header = headerBytes,
                payload = payloadBytes,
            )
        }

        fun writeTo(output: OutputStream, frame: Frame) {
            output.write(frame.encode())
            output.flush()
        }

        private fun readFully(input: InputStream, target: ByteArray) {
            var offset = 0
            while (offset < target.size) {
                val n = input.read(target, offset, target.size - offset)
                if (n < 0) {
                    throw EOFException("Unexpected EOF while reading frame body ($offset/${target.size})")
                }
                offset += n
            }
        }

        private data class ParsedHeader(
            val version: Int,
            val type: FrameType,
            val flags: Int,
            val reqId: Int,
            val streamId: Int,
            val headerLen: Int,
            val payloadLen: Int,
        )

        private fun parseFixedHeader(raw: ByteArray, maxPayloadLen: Int): ParsedHeader {
            if (raw[0] != ProtocolConstants.MAGIC[0] || raw[1] != ProtocolConstants.MAGIC[1]) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Invalid magic: 0x${(raw[0].toInt() and 0xFF).toString(16)} 0x${(raw[1].toInt() and 0xFF).toString(16)}",
                )
            }
            val version = raw[2].toInt() and 0xFF
            if (version != ProtocolConstants.VERSION) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Unsupported protocol version: $version",
                )
            }
            val type = FrameType.fromCode(raw[3].toInt() and 0xFF)
            val flags = raw[4].toInt() and 0xFF
            val buf = ByteBuffer.wrap(raw, 5, 14).order(ByteOrder.BIG_ENDIAN)
            val reqId = buf.int
            val streamId = buf.int
            val headerLen = buf.short.toInt() and 0xFFFF
            val payloadLenUnsigned = buf.int.toLong() and 0xFFFF_FFFFL
            if (payloadLenUnsigned > maxPayloadLen.toLong()) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "Payload length $payloadLenUnsigned exceeds max $maxPayloadLen",
                )
            }
            return ParsedHeader(
                version = version,
                type = type,
                flags = flags,
                reqId = reqId,
                streamId = streamId,
                headerLen = headerLen,
                payloadLen = payloadLenUnsigned.toInt(),
            )
        }
    }
}
