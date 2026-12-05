package com.connekt.sdk

import com.connekt.sdk.protocol.ProtocolConstants

/**
 * Well-known routing destinations for channel messaging.
 */
object Target {
    /** The central PC Hub. Default destination for all outbound channel calls. */
    const val PC: String = ProtocolConstants.PEER_PC

    /** Broadcast destination delivering unidirectional `DATA` to all other online peers. */
    const val ALL: String = ProtocolConstants.PEER_BROADCAST
}
