#[cfg(unix)]
mod unix_signals {
    use serde_json::Value;
    use std::process::Stdio;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;

    async fn send_sigterm(pid: u32) {
        let status = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await
            .expect("invoke kill -TERM");
        assert!(status.success(), "kill -TERM {pid} failed");
    }

    async fn child_pids_of(parent_pid: u32) -> Vec<u32> {
        let Ok(out) = Command::new("pgrep")
            .args(["-P", &parent_pid.to_string()])
            .output()
            .await
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
            .collect()
    }

    async fn is_pid_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
    }

    /// Sidecar / process-manager lifecycle: sending `SIGTERM` immediately after `--ready-json`
    /// MUST trigger graceful shutdown and exit cleanly with exit code `0` (zero signal-registration race).
    #[tokio::test]
    async fn sigterm_immediately_after_ready_exits_cleanly_with_code_zero() {
        let mut child = Command::new(env!("CARGO_BIN_EXE_connekt-hub"))
            .args([
                "--listen",
                "127.0.0.1:0",
                "--no-adb",
                "--no-usbmux",
                "--no-lan-ws",
                "--ready-json",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn connekt-hub");

        let pid = child.id().expect("child pid");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut ready_line = String::new();
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut ready_line))
            .await
            .expect("ready line timeout")
            .expect("read ready line");

        let ready: Value = serde_json::from_str(ready_line.trim()).expect("valid ready json");
        assert_eq!(ready["event"], "ready");

        // Send SIGTERM immediately after readiness.
        send_sigterm(pid).await;

        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("connekt-hub must exit promptly on SIGTERM")
            .expect("wait child");
        assert!(
            status.success(),
            "connekt-hub must exit cleanly with status 0 on SIGTERM, got: {status:?}"
        );
        assert_eq!(status.code(), Some(0));
    }

    /// Graceful `SIGTERM` shutdown MUST terminate and reap spawned Bonjour advertiser children
    /// (e.g. `/usr/bin/dns-sd` on macOS or `avahi-publish-service` on Linux) before exiting.
    #[tokio::test]
    async fn sigterm_reaps_bonjour_advertiser_child_process() {
        let mut child = Command::new(env!("CARGO_BIN_EXE_connekt-hub"))
            .args([
                "--listen",
                "0.0.0.0:0",
                "--no-adb",
                "--no-usbmux",
                "--no-udp-discovery",
                "--ready-json",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn connekt-hub with bonjour");

        let pid = child.id().expect("child pid");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut ready_line = String::new();
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut ready_line))
            .await
            .expect("ready line timeout")
            .expect("read ready line");

        let ready: Value = serde_json::from_str(ready_line.trim()).expect("valid ready json");
        assert_eq!(ready["event"], "ready");
        assert_eq!(ready["bonjour_enabled"], true);

        // On macOS, wait briefly for `/usr/bin/dns-sd` child to spawn so we explicitly verify it is reaped.
        let mut observed_children = Vec::new();
        for _ in 0..20 {
            observed_children = child_pids_of(pid).await;
            if !observed_children.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        #[cfg(target_os = "macos")]
        assert!(
            !observed_children.is_empty(),
            "expected macOS Bonjour advertiser (`dns-sd`) child process to spawn"
        );

        send_sigterm(pid).await;

        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("connekt-hub must exit promptly on SIGTERM")
            .expect("wait child");
        assert!(
            status.success(),
            "connekt-hub must exit cleanly with status 0 on SIGTERM, got: {status:?}"
        );

        // Every observed Bonjour child PID must already be terminated & reaped.
        for cpid in observed_children {
            assert!(
                !is_pid_alive(cpid).await,
                "Bonjour child process {cpid} leaked after SIGTERM shutdown"
            );
        }
    }
}

#[tokio::test]
async fn loopback_ready_urls_are_reachable_and_not_advertised() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;
    for addr in ["127.0.0.1:0", "[::1]:0"] {
        if addr.starts_with('[') && tokio::net::TcpListener::bind(addr).await.is_err() {
            continue;
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_connekt-hub"))
            .args(["--listen", addr, "--no-adb", "--no-usbmux", "--ready-json"])
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
        let bound = ready["addr"].as_str().unwrap();
        assert_eq!(
            ready["control_ws_url"],
            format!("ws://{bound}/api/v1/control")
        );
        assert_eq!(ready["device_ws_url"], format!("ws://{bound}/ws"));
        assert_eq!(ready["bonjour_enabled"], false);
        assert_eq!(ready["lan_urls"], serde_json::json!([]));
        let health = format!("{}/health", ready["api_url"].as_str().unwrap());
        let res = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(health)
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
        child.kill().await.unwrap();
    }
}
