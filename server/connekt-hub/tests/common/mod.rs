use std::time::Duration;

// A fresh macOS debug executable can spend several seconds in OS checks
// before main runs. Keep post-ready request and shutdown deadlines separate.
pub const READY_TIMEOUT: Duration = if cfg!(target_os = "macos") {
    Duration::from_secs(30)
} else {
    Duration::from_secs(5)
};
