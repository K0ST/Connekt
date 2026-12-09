mod common;

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

fn hub_command(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connekt-hub"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("CONNEKT_") {
            cmd.env_remove(key);
        }
    }
    cmd.args([
        "--transports",
        "lan",
        "--no-udp-discovery",
        "--no-bonjour",
        "--ready-json",
    ])
    .args(args)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    cmd
}

async fn start(args: &[&str]) -> (Child, Value) {
    let mut child = hub_command(args).spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    timeout(common::READY_TIMEOUT, output.read_line(&mut line))
        .await
        .expect("Hub did not report readiness before the startup deadline")
        .unwrap();
    let ready: Value = serde_json::from_str(&line).expect("expected a ready event");
    assert_eq!(ready["event"], "ready");
    (child, ready)
}

#[tokio::test]
async fn ready_control_url_connects_without_reconstructing_the_app_id() {
    for id in ["", "alpha", "a + &token=x/#%?=\u{5e94}\u{7528}"] {
        let mut args = vec!["--listen", "127.0.0.1:0"];
        if !id.is_empty() {
            args.extend(["--app-id", id]);
        }
        let (mut child, ready) = start(&args).await;
        let url = ready["control_ws_url"].as_str().unwrap();
        if id.is_empty() {
            let addr = ready["addr"].as_str().unwrap();
            assert_eq!(url, format!("ws://{addr}/api/v1/control"));
        }
        let (mut ws, _) = timeout(WAIT, tokio_tungstenite::connect_async(url))
            .await
            .unwrap()
            .unwrap();
        let event = timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap();
        let snapshot: Value = serde_json::from_str(event.to_text().unwrap()).unwrap();
        assert_eq!(snapshot["event"], "peer_list");
        assert_eq!(snapshot["app_id"].as_str().unwrap_or_default(), id);
        child.kill().await.unwrap();
    }
}

#[tokio::test]
async fn named_hubs_start_independently_and_reject_an_explicit_busy_listener() {
    let (mut a, first) = start(&["--app-id", " alpha "]).await;
    let (mut b, second) = start(&["--app-id", "beta"]).await;
    assert_ne!(first["addr"], second["addr"]);
    assert_eq!(first["app_id"], "alpha");
    assert_eq!(first["adb_reverse_port"], 49337);
    assert_eq!(first["usbmux_port_range"], json!([49338, 49347]));
    assert_eq!(second["app_id"], "beta");
    assert_eq!(second["adb_reverse_port"], 36621);
    assert_eq!(second["usbmux_port_range"], json!([36622, 36631]));

    let addr = first["addr"].as_str().unwrap();
    let conflict = timeout(
        WAIT,
        hub_command(&["--app-id", "third", "--listen", addr]).output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());
    assert!(!conflict.stderr.is_empty());
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    for ready in [&first, &second] {
        let url = format!("{}/health", ready["api_url"].as_str().unwrap());
        let health: Value = client.get(url).send().await.unwrap().json().await.unwrap();
        assert_eq!(health["app_id"], ready["app_id"]);
    }
    a.kill().await.unwrap();
    b.kill().await.unwrap();
}

#[tokio::test]
async fn explicit_usb_ports_override_named_defaults_and_match_legacy_ports() {
    let (mut a, named) = start(&[
        "--app-id",
        "alpha",
        "--adb-reverse-port",
        "19527",
        "--usbmux-port-start",
        "19530",
        "--usbmux-port-end",
        "19539",
    ])
    .await;
    let (mut b, default) = start(&["--listen", "127.0.0.1:0"]).await;
    assert_eq!(default["app_id"], "");
    for ready in [&named, &default] {
        assert_eq!(ready["adb_reverse_port"], 19527);
        assert_eq!(ready["usbmux_port_range"], json!([19530, 19539]));
    }
    a.kill().await.unwrap();
    b.kill().await.unwrap();
}
