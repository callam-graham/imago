use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use clap::Parser;
use imago_client::Client;
use imago_import::backup::{Backup, External, newest_dump};
use imago_import::immich::Immich;
use imago_import::{Import, Source};
use imago_protocol::LoginRequest;
use tracing_subscriber::EnvFilter;

/// Copy one person's Immich library to Imago
///
/// It comes from a backup of Immich, for which nothing of Immich has to run, or from
/// Immich itself. Neither is changed. The import can be stopped and started again, and
/// only copies what is new. It runs once for each person who has photos in Immich.
#[derive(Debug, Parser)]
#[command(name = "imago-import", version)]
struct Args {
    /// A backup of Immich's media directory, its `UPLOAD_LOCATION`
    #[arg(long, value_name = "DIR", required_unless_present = "immich")]
    backup: Option<PathBuf>,

    /// The dump of Immich's database [default: the newest in the backup's `backups`]
    #[arg(long, value_name = "FILE", requires = "backup")]
    dump: Option<PathBuf>,

    /// Whose photos to take from the backup, if it has those of several people
    #[arg(long, value_name = "NAME_OR_EMAIL", requires = "backup")]
    immich_user: Option<String>,

    /// Where an external library's directory is now. Can be given several times
    #[arg(long, value_name = "IMMICH_DIR=DIR", requires = "backup")]
    external: Vec<External>,

    /// Instead of a backup, the address of a running Immich, such as http://192.168.1.10:2283
    #[arg(long, value_name = "URL", conflicts_with = "backup", requires = "immich_key_file")]
    immich: Option<String>,

    /// File with an API key, made in Immich under Account settings
    #[arg(long, value_name = "FILE", requires = "immich")]
    immich_key_file: Option<PathBuf>,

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

    /// Only say what there is to copy, and what a backup lacks
    #[arg(long)]
    dry_run: bool,
}

fn secret(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let secret = text.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(!secret.is_empty(), "{} is empty", path.display());
    Ok(secret)
}

fn source(args: &Args) -> anyhow::Result<Source> {
    if let (Some(url), Some(key)) = (&args.immich, &args.immich_key_file) {
        return Ok(Source::Live(Immich::new(url, secret(key)?)?));
    }
    let dir = args.backup.as_deref().context("--backup or --immich is needed")?;
    let dump = args.dump.clone().map_or_else(|| newest_dump(dir), Ok)?;
    tracing::info!("reading {}", dump.display());
    let backup = Backup::open(dir, &dump, args.immich_user.as_deref(), args.external.clone())?;
    Ok(Source::Backup(Box::new(backup)))
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    let filter =
        EnvFilter::try_from_env("IMAGO_LOG").unwrap_or_else(|_| EnvFilter::new("warn,imago_import=info"));
    tracing_subscriber::fmt().with_env_filter(filter).without_time().with_writer(std::io::stderr).init();
    let args = Args::parse();
    let from = source(&args)?;
    let dry_run = args.dry_run;
    let mut imago = Client::new(&args.imago, None)?;
    let login = LoginRequest {
        username: args.user,
        password: secret(&args.password_file)?,
        device: "imago-import".into(),
    };
    imago.login(&login).await.context("signing in to Imago")?;

    let import = Import::new(from, imago.clone(), args.parallel);
    let result = import.run(dry_run).await;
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
    if dry_run {
        println!("{} things would be left out:", report.problems.len());
    } else {
        println!("{} things were left out; another run tries them again:", report.problems.len());
    }
    report.problems.iter().for_each(|p| println!("- {p}"));
    Ok(ExitCode::FAILURE)
}
