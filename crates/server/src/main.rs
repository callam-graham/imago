use std::future::Future;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use imago_server::config::{Args, Listen};
use imago_server::files::{Files, Library};
use imago_server::previews::Queue;
use imago_server::store::Store;
use imago_server::{App, auth, previews, router, scan};
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

/// How long transfers in progress may take to end. ruix waits ten seconds before it kills a service.
const GRACE: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_env("IMAGO_LOG")
        .unwrap_or_else(|_| EnvFilter::new("warn,imago_server=info,imago_media=info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::io::stderr).init();

    let mut args = Args::parse();
    args.check()?;
    std::fs::create_dir_all(&args.data).with_context(|| format!("creating {}", args.data.display()))?;
    // It holds password hashes, and everyone's photos.
    std::fs::set_permissions(&args.data, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("making {} private", args.data.display()))?;

    // Before anything that takes time: as the first process of a container it would
    // otherwise not hear SIGTERM, and a database server may be long in coming.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let store = tokio::select! {
        store = Store::open(args.backend()?) => store?,
        _ = terminate.recv() => return Ok(()),
        _ = interrupt.recv() => return Ok(()),
    };
    auth::bootstrap(&store, &args.admin_name, args.admin_password_file.as_deref()).await?;
    let mut libraries = Vec::new();
    for library in &args.libraries {
        match auth::user_by_name(&store, &library.user) {
            Some(user) => libraries.push(Library::new(library, &user.id)),
            // They may be created in a moment, by the administrator.
            None => tracing::warn!(
                "{} is left out: there is no user {:?}. Create them and restart",
                library.root.display(),
                library.user
            ),
        }
    }
    let photos = args.photos.clone().unwrap_or_else(|| args.data.join("photos"));
    let app = Arc::new(App {
        store,
        files: Files::open(photos, &args.data, libraries)?,
        previews: Queue::default(),
        logins: auth::Logins::new()?,
        scanning: tokio::sync::Mutex::default(),
    });
    let router = router(app.clone(), args.web)?;
    let half = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
    previews::start(&app, args.workers.unwrap_or(half));
    tokio::spawn(scan::run(app, args.scan_hours, args.trash_days));

    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::select! { _ = terminate.recv() => {}, _ = interrupt.recv() => {} }
        tracing::info!("stopping");
        let _ = stop.send(true);
    });
    let wait = |mut stopped: tokio::sync::watch::Receiver<bool>| async move {
        let _ = stopped.wait_for(|s| *s).await;
    };
    let shutdown = wait(stopped.clone());
    let server: Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>> = match &args.listen {
        Listen::Tcp(address) => {
            let listener =
                TcpListener::bind(address).await.with_context(|| format!("listening on {address}"))?;
            tracing::info!("listening on http://{}", listener.local_addr()?);
            Box::pin(axum::serve(listener, router).with_graceful_shutdown(shutdown).into_future())
        }
        Listen::Unix(path) => {
            let listener = bind_unix(path).with_context(|| format!("listening on {}", path.display()))?;
            tracing::info!("listening on {}", path.display());
            Box::pin(axum::serve(listener, router).with_graceful_shutdown(shutdown).into_future())
        }
    };
    tokio::select! {
        result = server => result?,
        () = async { wait(stopped).await; tokio::time::sleep(GRACE).await } => {}
    }
    // A decoder that is in the middle of a photo is not waited for.
    std::process::exit(0)
}

fn bind_unix(path: &Path) -> std::io::Result<UnixListener> {
    // Left by a server that was killed. Anything that is not a socket stays.
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    // The proxy runs as another account. Who can reach the socket is up to its
    // directory, and everything but the sign-in needs a session anyway.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}
