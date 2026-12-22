#![recursion_limit = "256"]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod api;
mod config;
mod crypto;
mod dashboard;
mod db;
mod executors;
mod handlers;
mod oauth;
mod providers;
mod routing;
mod server;
mod services;
mod ssrf;
mod translator;
mod ui;

const USAGE: &str = "\
usage: polaris [serve] [--port N] [--data-dir P] [--host H] [--database-url URL]
       polaris --version
       polaris --help

Flags override PORT, DATA_DIR, HOST and DATABASE_URL. Defaults: port 20127, host 127.0.0.1.";

/// Parsed command line. Flags are applied to the environment before startup.
#[derive(Debug, PartialEq)]
enum Command {
    Serve,
    Version,
    Help,
}

/// Parses `args` (without the program name) and sets `PORT`, `DATA_DIR` and `HOST` from flags.
fn parse_args(args: &[String]) -> Result<Command, String> {
    let command = Command::Serve;
    let mut iter = args.iter();
    let mut first = true;
    while let Some(arg) = iter.next() {
        let value = |name: &str, it: &mut std::slice::Iter<String>| {
            it.next().cloned().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "serve" if first => {}
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            "--port" => unsafe_set("PORT", &value("--port", &mut iter)?)?,
            "--data-dir" => unsafe_set("DATA_DIR", &value("--data-dir", &mut iter)?)?,
            "--host" => unsafe_set("HOST", &value("--host", &mut iter)?)?,
            "--database-url" => unsafe_set("DATABASE_URL", &value("--database-url", &mut iter)?)?,
            other => return Err(format!("unknown argument: {other}")),
        }
        first = false;
    }
    Ok(command)
}

/// Sets an env var before any threads start (called from `main` prior to the runtime
/// doing work). Validates the port before it is stored.
fn unsafe_set(key: &str, value: &str) -> Result<(), String> {
    if key == "PORT" && value.parse::<u16>().is_err() {
        return Err(format!("invalid port: {value}"));
    }
    // SAFETY: only called from `main` before any other thread is spawned.
    unsafe { std::env::set_var(key, value) };
    Ok(())
}

fn worker_threads() -> usize {
    std::env::var("POLARIS_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(4)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Command::Version) => {
            println!("polaris {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Serve) => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(worker_threads())
            .enable_all()
            .build()?
            .block_on(serve()),
        Err(message) => {
            eprintln!("polaris: {message}\n{USAGE}");
            std::process::exit(2);
        }
    }
}

async fn serve() -> anyhow::Result<()> {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "polaris=info".into()))
        .with(tracing_subscriber::fmt::layer())
        .with(services::console_log::ConsoleLayer)
        .init();

    let url = db::database_url()?;
    let pool = db::open(&url).await?;
    services::replay::start_cleanup(pool.clone());
    services::custom_caps_override::init(pool.clone());
    oauth::start_background_refresh(pool.clone());
    services::model_sync::start(pool.clone());

    let listener = tokio::net::TcpListener::bind((config::host().as_str(), config::port())).await?;
    tracing::info!("listening on {}", listener.local_addr()?);
    axum::serve(listener, server::router(pool).into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(server::shutdown_notify().notified())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_commands_and_rejects_unknown() {
        assert_eq!(parse_args(&args(&[])), Ok(Command::Serve));
        assert_eq!(parse_args(&args(&["serve"])), Ok(Command::Serve));
        assert_eq!(parse_args(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse_args(&args(&["-h"])), Ok(Command::Help));
        assert!(parse_args(&args(&["--bogus"])).is_err());
        assert!(parse_args(&args(&["--port"])).is_err());
        assert!(parse_args(&args(&["--port", "abc"])).is_err());
    }

    #[test]
    fn host_defaults_to_loopback() {
        // SAFETY: test-only env mutation; this test does not run concurrently with another reader of HOST.
        unsafe { std::env::remove_var("HOST") };
        assert_eq!(config::host(), "127.0.0.1");
    }

    #[test]
    fn worker_threads_defaults_to_four_and_accepts_override() {
        // SAFETY: test-only env mutation; no other test reads POLARIS_WORKERS.
        unsafe { std::env::remove_var("POLARIS_WORKERS") };
        assert_eq!(worker_threads(), 4);
        // SAFETY: single-test env check for POLARIS_WORKERS.
        unsafe { std::env::set_var("POLARIS_WORKERS", "0") };
        assert_eq!(worker_threads(), 4);
        // SAFETY: single-test env check for POLARIS_WORKERS.
        unsafe { std::env::set_var("POLARIS_WORKERS", "8") };
        assert_eq!(worker_threads(), 8);
        // SAFETY: cleanup POLARIS_WORKERS after test.
        unsafe { std::env::remove_var("POLARIS_WORKERS") };
    }
}
