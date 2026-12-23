//! What Imago makes of a file, with its preview written to /tmp or the like:
//!   cargo run -p imago-media --example look -- FILE PREVIEW.jpg

use std::path::PathBuf;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1).map(PathBuf::from);
    let (file, preview) = (args.next().context("which file?")?, args.next());
    let name = file.file_name().and_then(|n| n.to_str()).context("its name")?;
    println!("{:#?}", imago_media::inspect(&file, name)?);
    let start = std::time::Instant::now();
    let made = imago_media::render(&file, name)?;
    println!("{} × {}, in {:?}", made.width, made.height, start.elapsed());
    if let Some(preview) = preview {
        std::fs::write(preview, made.preview)?;
    }
    Ok(())
}
