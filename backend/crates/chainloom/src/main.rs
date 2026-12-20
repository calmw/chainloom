use anyhow::{Context, Result};
use chainloom_chain::ChainIdentity;
use clap::{Parser, Subcommand, ValueEnum};
use std::{net::SocketAddr, time::Duration};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Migrate,
    /// Replay canonical logs and enqueue enabled enrichment tasks (inclusive).
    Replay {
        #[arg(long)]
        from: i64,
        #[arg(long)]
        to: i64,
    },
    Run {
        #[arg(long, value_enum, default_value = "api")]
        mode: Mode,
        #[arg(long, env = "CHAINLOOM_BIND", default_value = "127.0.0.1:8080")]
        bind: SocketAddr,
    },
}
#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Api,
    Indexer,
    Worker,
    Stats,
    Verifier,
    All,
}

fn required(key: &str) -> Result<String> {
    std::env::var(key).with_context(|| format!("set {key}"))
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    match Cli::parse().command {
        Command::Replay { from, to } => {
            let pool = chainloom_store::connect(&required("DATABASE_URL")?, 1).await?;
            let count = chainloom_store::import::replay(&pool, from, to).await?;
            tracing::info!(count, "replayed canonical blocks");
            pool.close().await;
        }
        Command::Migrate => {
            let pool = chainloom_store::connect(&required("DATABASE_URL")?, 1).await?;
            chainloom_store::MIGRATOR.run(&pool).await?;
            pool.close().await;
        }
        Command::Run { mode, bind } => run(mode, bind).await?,
    }
    Ok(())
}

async fn run(mode: Mode, bind: SocketAddr) -> Result<()> {
    let stop = CancellationToken::new();
    let mut tasks = JoinSet::<Result<()>>::new();
    if matches!(mode, Mode::Indexer | Mode::Worker | Mode::All) {
        let provider = chainloom_rpc::AlloyProvider::http(&required("RPC_URL")?)?;
        let expected = ChainIdentity {
            chain_id: required("CHAIN_ID")?.parse()?,
            genesis: required("GENESIS_HASH")?.parse()?,
        };
        let url = required("DATABASE_URL")?;
        if matches!(mode, Mode::Worker) {
            let pool = chainloom_store::connect(&url, 16).await?;
            tasks.spawn(chainloom_enrich::run(
                pool,
                provider,
                expected,
                stop.clone(),
            ));
        } else {
            let start = std::env::var("START_HEIGHT")
                .unwrap_or_else(|_| "0".into())
                .parse()?;
            tasks.spawn(chainloom_indexer::run(
                provider,
                expected,
                url,
                start,
                stop.clone(),
            ));
        }
    }
    if matches!(mode, Mode::Api | Mode::All | Mode::Stats | Mode::Verifier) {
        let router = match mode {
            Mode::Stats => chainloom_stats::router(
                chainloom_store::connect(&required("READ_DATABASE_URL")?, 4).await?,
            ),
            Mode::Verifier => {
                chainloom_verifier::router(
                    chainloom_store::connect(&required("DATABASE_URL")?, 4).await?,
                    required("SOLC_PATH")?,
                    required("VERIFIER_TOKEN")?,
                )
                .await?
            }
            _ => {
                let queries = match std::env::var("READ_DATABASE_URL") {
                    Ok(url) => Some(chainloom_query::Queries(
                        chainloom_store::ReadStore::open(&url).await?,
                    )),
                    Err(_) => None,
                };
                chainloom_api::router(queries)
            }
        };
        let listener = tokio::net::TcpListener::bind(bind).await?;
        tracing::info!(addr=%listener.local_addr()?,"HTTP listening");
        let cancel = stop.clone();
        tasks.spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(cancel.cancelled_owned())
            .await?;
            Ok(())
        });
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let result = tokio::select! {
        signal = tokio::signal::ctrl_c() => signal.map_err(anyhow::Error::from),
        _ = term.recv() => Ok(()),
        exited = tasks.join_next() => match exited {
            Some(Ok(Err(err))) => Err(err),
            Some(Err(err)) => Err(err.into()),
            _ => Err(anyhow::anyhow!("critical task stopped")),
        }
    };
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(task) = tasks.join_next().await {
            task??;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    tracing::info!("shutdown complete");
    result
}
