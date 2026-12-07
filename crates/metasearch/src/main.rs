use metasearch::{start_server, MetasearchConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    // Allow overriding port via METASEARCH_PORT (defaults to 8787 for standalone runs, 0 = ephemeral).
    let port: u16 = std::env::var("METASEARCH_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8787);

    let config = MetasearchConfig {
        port,
        ..Default::default()
    };

    let server = start_server(config).await?;
    println!("Metasearch UI available at {}", server.base_url());

    tokio::signal::ctrl_c().await?;
    println!("Shutting down metasearch server...");
    server.shutdown().await;
    Ok(())
}
