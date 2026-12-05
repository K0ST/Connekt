import Foundation

/// Well-known routing destinations for Connekt channel messaging.
public enum Target {
    /// Central PC Hub (default destination for all Peer outbound calls).
    public static let pc: String = "pc"
    /// Broadcast destination delivering unidirectional DATA / STREAM to all other online peers.
    public static let all: String = "*"
}
