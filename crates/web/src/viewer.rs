//! One photo or video on the whole screen.

use imago_protocol::time::{clock, day_title};
use imago_protocol::{Asset, AssetKind, AssetPatch, BatchAction, PreviewState, Tile, Visibility};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::grid::{AddToAlbum, Shown, Source};
use crate::{Changes, Session, api};

/// Keys typed into a field are not commands.
fn typing(event: &web_sys::KeyboardEvent) -> bool {
    let field = event.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
    field.is_some_and(|e| ["INPUT", "TEXTAREA", "SELECT"].contains(&e.tag_name().as_str()))
        || event.ctrl_key()
        || event.meta_key()
        || event.alt_key()
}

#[component]
pub fn Viewer(shown: Shown) -> impl IntoView {
    let changes = expect_context::<Changes>();
    let source = shown.source.get_value();
    let own = source == Source::Own;
    let about = RwSignal::new(false);
    let adding = RwSignal::new(false);
    let changed = StoredValue::new(false);
    let details: LocalResource<Option<Asset>> = LocalResource::new(move || {
        let id = shown.open.get();
        async move {
            match id {
                Some(id) if own => api::asset(&id).await.ok(),
                _ => None,
            }
        }
    });
    let asset = RwSignal::new(None::<Asset>);
    Effect::new(move |_| asset.set(details.get().flatten()));
    let session = use_context::<Session>();
    let mine = move || {
        let me = session.and_then(|s| s.0.get()).map(|u| u.id);
        asset.with(|a| a.as_ref().is_some_and(|a| Some(&a.owner_id) == me.as_ref()))
    };

    // The page behind is stale after a change, and is fetched again when this one is closed.
    let close = move || {
        shown.open.set(None);
        if changed.get_value() {
            changes.changed();
        }
    };
    let favorite = move || {
        let Some(now) = asset.get_untracked().filter(|_| mine()) else { return };
        spawn_local(async move {
            let patch = AssetPatch { favorite: Some(!now.favorite), ..Default::default() };
            if let Ok(new) = api::patch_asset(&now.id, &patch).await {
                changed.set_value(true);
                asset.set(Some(new));
            }
        });
    };
    let trash = move || {
        let Some(now) = asset.get_untracked().filter(|_| mine()) else { return };
        spawn_local(async move {
            let action = if now.trashed_at.is_some() { BatchAction::Restore } else { BatchAction::Trash };
            if api::batch(vec![now.id.clone()], action).await.is_ok() {
                changed.set_value(true);
                shown.step(true);
                // It was the last one.
                if shown.open.get_untracked().as_ref() == Some(&now.id) {
                    close();
                }
            }
        });
    };
    let keys = window_event_listener(leptos::ev::keydown, move |event| {
        if typing(&event) || adding.get_untracked() {
            return;
        }
        match event.key().as_str() {
            "Escape" => close(),
            "ArrowRight" => shown.step(true),
            "ArrowLeft" => shown.step(false),
            "i" if own => about.update(|a| *a = !*a),
            "f" if own => favorite(),
            "Delete" if own => trash(),
            _ => return,
        }
        event.prevent_default();
    });
    on_cleanup(move || keys.remove());

    let tile = Memo::new(move |_| shown.open.get().and_then(|id| shown.tile(&id)));
    let originals = !matches!(source, Source::Shared(_, false));
    let source = StoredValue::new(source);
    let address = move |id: &str, what: &str| source.with_value(|s| s.address(id, what));
    let stage = move || tile.get().map(|t| view! { <Stage tile=t source=source originals /> });
    view! {
        <div class="viewer" role="dialog" aria-label="Photo">
            <div class="stage">
                <div class="tools">
                    <button on:click=move |_| close() aria-label="Close">"✕"</button>
                    <span class="space"></span>
                    <Show when=mine>
                        <button on:click=move |_| favorite() title="Favourite (f)">
                            {move || if asset.with(|a| a.as_ref().is_some_and(|a| a.favorite)) { "♥" } else { "♡" }}
                        </button>
                        <button on:click=move |_| adding.set(true)>"Add to album"</button>
                        <button on:click=move |_| trash() title="Delete">
                            {move || if asset.with(|a| a.as_ref().is_some_and(|a| a.trashed_at.is_some())) { "Restore" } else { "Trash" }}
                        </button>
                    </Show>
                    {originals.then(|| view! {
                        <a class="button" download
                            href=move || shown.open.get().map(|id| address(&id, "original?download=true"))>"Download"</a>
                    })}
                    {own.then(|| view! {
                        <button on:click=move |_| about.update(|a| *a = !*a) title="About (i)">"About"</button>
                    })}
                </div>
                <button class="step back" on:click=move |_| shown.step(false) aria-label="Previous">"‹"</button>
                {stage}
                <button class="step next" on:click=move |_| shown.step(true) aria-label="Next">"›"</button>
            </div>
            <Show when=move || about.get()>
                {move || asset.get().map(|a| view! {
                    <About asset=a mine=mine() saved=move |new| { changed.set_value(true); asset.set(Some(new)); } />
                })}
            </Show>
            <Show when=move || adding.get()>
                <AddToAlbum ids=shown.open.get_untracked().into_iter().collect() done=move |_| adding.set(false) />
            </Show>
        </div>
    }
}

#[component]
fn Stage(tile: Tile, source: StoredValue<Source>, originals: bool) -> impl IntoView {
    let address = |what: &str| source.with_value(|s| s.address(&tile.id, what));
    let failed = RwSignal::new(false);
    if tile.kind == AssetKind::Video && originals {
        let (video, poster) = (address("original"), tile.ready.then(|| address("preview")));
        return view! {
            <Show when=move || !failed.get()
                fallback=|| view! { <p>"This browser cannot play the video. It can be downloaded."</p> }>
                <video src=video.clone() poster=poster.clone() controls autoplay playsinline
                    on:error=move |_| failed.set(true)></video>
            </Show>
        }
        .into_any();
    }
    if tile.ready {
        view! { <img src=address("preview") alt="" /> }.into_any()
    } else {
        view! { <p>"There is no preview of this file. It can be downloaded."</p> }.into_any()
    }
}

#[expect(clippy::cast_precision_loss, reason = "shown with one decimal")]
pub fn bytes(n: u64) -> String {
    let units = ["bytes", "kB", "MB", "GB", "TB"];
    let (mut n, mut unit) = (n as f64, 0);
    while n >= 1000.0 && unit + 1 < units.len() {
        n /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{n} bytes") } else { format!("{n:.1} {}", units[unit]) }
}

#[component]
fn About(asset: Asset, mine: bool, saved: impl Fn(Asset) + Copy + 'static) -> impl IntoView {
    let id = StoredValue::new(asset.id.clone());
    let description = RwSignal::new(asset.description.clone());
    let tags = RwSignal::new(asset.tags.join(", "));
    let problem = RwSignal::new(None::<String>);
    let save = move |patch: AssetPatch| {
        spawn_local(async move {
            match api::patch_asset(&id.get_value(), &patch).await {
                Ok(asset) => saved(asset),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let row = |name: &'static str, value: String| {
        (!value.is_empty()).then(|| view! { <dt>{name}</dt> <dd>{value}</dd> })
    };
    let join = |parts: Vec<Option<String>>| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let c = &asset.camera;
    let make = c.make.clone().filter(|make| !c.model.as_ref().is_some_and(|m| m.starts_with(make.as_str())));
    let settings = join(vec![
        c.f_number.map(|f| format!("ƒ/{f:.1}")),
        c.exposure.as_ref().map(|e| format!("{e} s")),
        c.iso.map(|i| format!("ISO {i}")),
        c.focal_length.map(|f| format!("{f:.0} mm")),
    ]);
    let place = [&asset.place.city, &asset.place.state, &asset.place.country];
    let place = place.into_iter().filter_map(Clone::clone).collect::<Vec<_>>().join(", ");
    let position = asset.latitude.zip(asset.longitude);
    let archived = asset.visibility == Visibility::Archive;
    view! {
        <aside aria-label="About">
            {mine.then(|| view! {
                <textarea placeholder="Description" aria-label="Description" bind:value=description
                    on:change=move |_| save(AssetPatch { description: Some(description.get_untracked()), ..Default::default() })>
                </textarea>
            })}
            {(!mine).then(|| view! { <p>{asset.description.clone()}</p> })}
            {move || problem.get().map(|e| view! { <p class="error">{e}</p> })}
            <dl>
                {row("Taken", format!("{}, {}", day_title(asset.local_ms), clock(asset.local_ms)))}
                {row("Place", place)}
                {position.map(|(lat, lon)| view! {
                    <dd><a target="_blank" rel="noreferrer"
                        href=format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=15/{lat}/{lon}")>
                        {format!("{lat:.5}, {lon:.5}")}</a></dd>
                })}
                {(!asset.people.is_empty()).then(|| view! {
                    <dt>"People"</dt>
                    <dd>{asset.people.iter().map(|p| view! {
                        <a href=format!("/people/{}", p.id)>{if p.name.is_empty() { "Unnamed".to_owned() } else { p.name.clone() }}</a>" "
                    }).collect_view()}</dd>
                })}
                {row("Camera", join(vec![make, c.model.clone()]))}
                {row("Lens", c.lens.clone().unwrap_or_default())}
                {row("Settings", settings)}
                {row("File", asset.file_name.clone())}
                {row("Size", format!("{} × {}, {}", asset.width, asset.height, bytes(asset.size)))}
                {match &asset.preview { PreviewState::Failed(why) => row("No preview", why.clone()), _ => None }}
                {asset.external.then(|| view! { <dd class="quiet">"In an external library"</dd> })}
                {mine.then(|| view! {
                    <dt>"Tags"</dt>
                    <dd><input aria-label="Tags, separated by commas" placeholder="Separated by commas" bind:value=tags
                        on:change=move |_| {
                            let tags = tags.get_untracked().split(',').map(str::to_owned).collect();
                            save(AssetPatch { tags: Some(tags), ..Default::default() });
                        } /></dd>
                    <dt></dt>
                    <dd style="margin-top:.8rem"><button on:click=move |_| {
                        let visibility = if archived { Visibility::Timeline } else { Visibility::Archive };
                        save(AssetPatch { visibility: Some(visibility), ..Default::default() });
                    }>{if archived { "Move to timeline" } else { "Archive" }}</button></dd>
                })}
            </dl>
        </aside>
    }
}
