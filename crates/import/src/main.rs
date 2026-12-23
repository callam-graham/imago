use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use clap::Parser;
use imago_client::Client;
use imago_import::Import;
use imago_import::immich::Immich;
use imago_protocol::LoginRequest;
use tracing_subscriber::EnvFilter;

/// Copy one person's Immich library to Imago
///
/// Nothing is changed in Immich. It can be stopped and started again, and only copies
/// what is new. Everyone who has photos in Immich runs it once, with a key of their own.
#[derive(Debug, Parser)]
#[command(name = "imago-import", version)]
struct Args {
    /// Immich's address, such as http://192.168.1.10:2283
    #[arg(long, env = "IMMICH_URL", value_name = "URL")]
    immich: String,

    /// File with an API key, made in Immich under Account settings
    #[arg(long, env = "IMMICH_KEY_FILE", value_name = "FILE")]
    immich_key_file: PathBuf,

    /// Imago's address
    #[arg(long, env = "IMAGO_URL", value_name = "URL")]
    imago: String,

    /// The name of the Imago user the photos will belong to
    #[arg(long, env = "IMAGO_USER", value_name = "NAME")]
    user: String,

    /// File with that user's password
    #[arg(long, env = "IMAGO_PASSWORD_FILE", value_name = "FILE")]
    password_file: PathBuf,

    /// Files to copy at the same time
    #[arg(long, default_value_t = 3)]
    parallel: usize,

    /// Only say what there is to copy
    #[arg(long)]
    dry_run: bool,
}

fn secret(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let secret = text.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(!secret.is_empty(), "{} is empty", path.display());
    Ok(secret)
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    let filter =
        EnvFilter::try_from_env("IMAGO_LOG").unwrap_or_else(|_| EnvFilter::new("warn,imago_import=info"));
    tracing_subscriber::fmt().with_env_filter(filter).without_time().with_writer(std::io::stderr).init();
    let args = Args::parse();
    let immich = Immich::new(&args.immich, secret(&args.immich_key_file)?)?;
    let mut imago = Client::new(&args.imago, None)?;
    let login = LoginRequest {
        username: args.user,
        password: secret(&args.password_file)?,
        device: "imago-import".into(),
    };
    imago.login(&login).await.context("signing in to Imago")?;

    let import = Import::new(immich, imago.clone(), args.parallel);
    let result = import.run(args.dry_run).await;
    // A session that nobody will use again.
    let _ = imago.logout().await;
    let report = result?;
    println!(
        "Of {} photos and videos, {} were here and {} were copied, with {} albums and {} people.",
        report.found, report.before, report.copied, report.albums, report.people
    );
    if report.problems.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    println!("{} things were left out; another run tries them again:", report.problems.len());
    report.problems.iter().for_each(|p| println!("- {p}"));
    Ok(ExitCode::FAILURE)
}
