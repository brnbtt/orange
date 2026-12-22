//! The orange signalling relay.
//!
//! Deliberately tiny and media-free: it matches two peers by room code and
//! forwards their handshake. Video never passes through here, which is why a
//! minimal container on the cheapest tier is enough.

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    // Container platforms inject the port to listen on.
    let port = std::env::var("PORT").unwrap_or_else(|_| "9000".to_string());
    let addr = format!("0.0.0.0:{port}");

    tokio::select! {
        result = orange_signal::serve(&addr) => result,
        stopped = stop_requested() => {
            stopped?;
            println!("shutting down");
            Ok(())
        }
    }
}

/// Ctrl-C, or SIGTERM where it exists.
///
/// Containers are stopped with SIGTERM, and the relay is process 1 there. The
/// kernel ignores a signal process 1 has no handler for, so without this every
/// deploy left the old relay running until the platform killed it.
#[cfg(unix)]
async fn stop_requested() -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};

    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        interrupted = tokio::signal::ctrl_c() => interrupted?,
        _ = terminate.recv() => {}
    }
    Ok(())
}

#[cfg(not(unix))]
async fn stop_requested() -> Result<()> {
    tokio::signal::ctrl_c().await?;
    Ok(())
}
