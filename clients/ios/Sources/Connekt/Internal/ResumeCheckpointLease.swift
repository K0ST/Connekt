import Darwin
import Foundation

/// All SDK instances use the same marker inode, including when resuming files in the old location.
/// A one-byte open-file-description lock distinguishes separate clients within one process too.
/// Closing the descriptor (including on process exit) releases it without changing the marker's size.
internal final class ResumeCheckpointLease: Sendable {
    let key: String
    private let fd: Int32

    init(directory: URL, key: String) throws {
        guard key.utf8.count == 24, let offset = Int64(key.prefix(15), radix: 16) else {
            throw ConnektError(.invalidRequest, "Invalid checkpoint key")
        }
        let marker = directory.appendingPathComponent("owner")
        let descriptor = open(marker.path, O_RDWR | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard descriptor >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        var range = flock(l_start: offset, l_len: 1, l_pid: 0, l_type: Int16(F_WRLCK), l_whence: Int16(SEEK_SET))
        while fcntl(descriptor, F_OFD_SETLK, &range) != 0 {
            let code = errno
            if code == EINTR { continue }
            close(descriptor)
            if code == EAGAIN || code == EACCES {
                throw ConnektError(.queueFull, "Another receiver is using this checkpoint")
            }
            if code == ENOTSUP || code == EINVAL || code == ENOSYS {
                throw ConnektError(.destinationUnavailable, "This destination cannot lock checkpoints")
            }
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        self.fd = descriptor
        self.key = key
    }

    deinit { close(fd) }
}
