#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    connekt_runtime::run_cli(None, None).await
}
