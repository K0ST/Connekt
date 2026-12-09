#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    connekt_runtime::run_cli(
        Some(connekt_web_demo::demo_control_routes()),
        Some(connekt_web_demo::demo_device_routes()),
    )
    .await
}
