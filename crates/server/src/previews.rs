//! Makes previews in the background, a few at a time.

use std::sync::Arc;

use anyhow::Context;
use imago_protocol::PreviewState;
use tokio::sync::{Mutex, mpsc};

use crate::AppState;
use crate::files::Size;

pub struct Queue {
    add: mpsc::UnboundedSender<String>,
    waiting: Arc<Mutex<mpsc::UnboundedReceiver<String>>>,
}

impl Default for Queue {
    fn default() -> Self {
        let (add, waiting) = mpsc::unbounded_channel();
        Self { add, waiting: Arc::new(Mutex::new(waiting)) }
    }
}

impl Queue {
    pub fn add(&self, id: String) {
        // Only fails once the server is stopping; the asset is still pending at the next start.
        let _ = self.add.send(id);
    }
}

/// Start the workers, on what was left from the last time too.
pub fn start(app: &AppState, workers: usize) {
    for asset in app.store.assets.select(|a| a.preview == PreviewState::Pending && !a.missing) {
        app.previews.add(asset.id.clone());
    }
    for _ in 0..workers.max(1) {
        let app = app.clone();
        tokio::spawn(async move {
            loop {
                let next = app.previews.waiting.lock().await.recv().await;
                let Some(id) = next else { return };
                if let Err(e) = make(&app, &id).await {
                    // The database or the disk, not the photo: it stays pending.
                    tracing::error!("the previews of {id}: {e:#}");
                }
            }
        });
    }
}

pub async fn make(app: &AppState, id: &str) -> anyhow::Result<()> {
    let Some(asset) = app.store.assets.get(id).filter(|a| a.preview == PreviewState::Pending) else {
        return Ok(());
    };
    let path = app.files.original(&asset).context("its library is not configured")?;
    let name = asset.file_name.clone();
    let rendered = tokio::task::spawn_blocking(move || imago_media::render(&path, &name)).await;
    let rendered = match rendered {
        Ok(result) => result.map_err(|e| format!("{e:#}")),
        // A decoder's mistake about one photo is not the end of the others.
        Err(e) => Err(format!("the decoder failed: {e}")),
    };
    let (state, size, color) = match rendered {
        Ok(made) => {
            let (state, id) = (app.clone(), id.to_owned());
            let (size, color) = ((made.width, made.height), made.color.clone());
            tokio::task::spawn_blocking(move || {
                state.files.write_preview(&id, Size::Preview, &made.preview)?;
                state.files.write_preview(&id, Size::Thumb, &made.thumb)
            })
            .await??;
            (PreviewState::Ready, Some(size), Some(color))
        }
        Err(why) => {
            tracing::warn!("no previews of {} ({id}): {why}", asset.file_name);
            (PreviewState::Failed(why), None, None)
        }
    };
    let changed = app
        .store
        .assets
        .update([id], |a| {
            a.preview = state.clone();
            a.color.clone_from(&color);
            if let Some(size) = size {
                (a.width, a.height) = size;
            }
            true
        })
        .await?;
    if changed == 0 {
        // Deleted in the meantime.
        app.files.remove(&asset)?;
    }
    Ok(())
}
