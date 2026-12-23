//! Photos in rows, divided into months that are fetched as they come into view.

use std::collections::BTreeSet;

use gloo_timers::future::TimeoutFuture;
use imago_protocol::time::{DAY_MS, day_title, month_title};
use imago_protocol::{Album, AssetKind, BatchAction, Bucket, Filter, Tile};
use leptos::html::Section;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::viewer::Viewer;
use crate::{Changes, api};

/// Where the pictures come from.
#[derive(Clone, PartialEq)]
pub enum Source {
    Own,
    /// A link's key, and whether it opens the originals.
    Shared(String, bool),
}

impl Source {
    pub fn address(&self, id: &str, what: &str) -> String {
        match self {
            Self::Own => format!("/api/assets/{id}/{what}"),
            Self::Shared(key, _) => format!("/api/shared/{key}/{id}/{what}"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Month {
    pub bucket: StoredValue<Bucket>,
    pub tiles: RwSignal<Option<Vec<Tile>>>,
}

/// What a page of photos is made of.
#[derive(Clone, Copy)]
pub struct Shown {
    pub source: StoredValue<Source>,
    pub filter: StoredValue<Filter>,
    pub months: RwSignal<Vec<Month>>,
    pub picked: RwSignal<BTreeSet<String>>,
    pub open: RwSignal<Option<String>>,
}

impl Shown {
    fn new(source: Source, filter: Filter) -> Self {
        Self {
            source: StoredValue::new(source),
            filter: StoredValue::new(filter),
            months: RwSignal::new(Vec::new()),
            picked: RwSignal::default(),
            open: RwSignal::new(None),
        }
    }

    pub async fn load(self, month: Month) {
        if month.tiles.try_with_untracked(Option::is_some) != Some(false) {
            return;
        }
        let (name, filter) = (month.bucket.with_value(|b| b.month.clone()), self.filter.get_value());
        // Until the previews of new photos are made.
        for wait in [1000, 2000, 4000, 8000, 15000, 0] {
            let Ok(tiles) = api::month(&name, &filter).await else { return };
            let ready = tiles.iter().all(|t| t.ready);
            // None is left to tell when the page is gone.
            if month.tiles.try_set(Some(tiles)).is_some() || ready || wait == 0 {
                return;
            }
            TimeoutFuture::new(wait).await;
        }
    }

    pub fn tile(self, id: &str) -> Option<Tile> {
        self.months.with(|months| {
            months.iter().find_map(|m| m.tiles.with(|t| t.as_ref()?.iter().find(|t| t.id == id).cloned()))
        })
    }

    /// Open the photo beside the one that is open.
    pub fn step(self, forward: bool) {
        let Some(id) = self.open.get_untracked() else { return };
        let months = self.months.get_untracked();
        let place = months.iter().enumerate().find_map(|(m, month)| {
            let at = month.tiles.with_untracked(|t| t.as_ref()?.iter().position(|t| t.id == id))?;
            Some((m, at))
        });
        let Some((m, at)) = place else { return };
        let beside = if forward { Some(at + 1) } else { at.checked_sub(1) };
        let next =
            beside.and_then(|n| months[m].tiles.with_untracked(|t| Some(t.as_ref()?.get(n)?.id.clone())));
        if next.is_some() {
            self.open.set(next);
            return;
        }
        let Some(month) =
            (if forward { months.get(m + 1) } else { m.checked_sub(1).and_then(|m| months.get(m)) })
        else {
            return;
        };
        let month = *month;
        spawn_local(async move {
            self.load(month).await;
            let id = month.tiles.try_with_untracked(|t| {
                let tiles = t.as_ref()?;
                Some(if forward { tiles.first() } else { tiles.last() }?.id.clone())
            });
            if let Some(id) = id.flatten() {
                self.open.set(Some(id));
            }
        });
    }
}

/// The photos a filter lets through, with the tools to change them.
#[component]
pub fn Photos(
    #[prop(into)] filter: Signal<Filter>,
    /// Shown when there are none.
    empty: &'static str,
    /// The album they are in, if its photos may be taken out.
    #[prop(optional, into)]
    album: Option<Signal<Option<Album>>>,
) -> impl IntoView {
    let changes = expect_context::<Changes>();
    let found = LocalResource::new(move || {
        changes.0.track();
        let filter = filter.get();
        async move { (api::timeline(&filter).await, filter) }
    });
    move || {
        found.get().map(|(buckets, filter)| match buckets {
            Err(e) => view! { <p class="empty error">{e}</p> }.into_any(),
            Ok(buckets) if buckets.is_empty() => view! { <p class="empty">{empty}</p> }.into_any(),
            Ok(buckets) => {
                let shown = Shown::new(Source::Own, filter);
                shown.months.set(
                    buckets
                        .into_iter()
                        .map(|b| Month { bucket: StoredValue::new(b), tiles: RwSignal::new(None) })
                        .collect(),
                );
                view! { <Months shown /> <Selection shown album /> }.into_any()
            }
        })
    }
}

/// Photos that are all there already, as those of a shared album are.
#[component]
pub fn FixedPhotos(tiles: Vec<Tile>, source: Source) -> impl IntoView {
    let shown = Shown::new(source, Filter::default());
    let mut months: Vec<(Bucket, Vec<Tile>)> = Vec::new();
    for tile in tiles {
        let month = imago_protocol::time::month(tile.local_ms);
        match months.last_mut() {
            Some((bucket, tiles)) if bucket.month == month => tiles.push(tile),
            _ => months.push((Bucket { month, count: 0 }, vec![tile])),
        }
    }
    let month =
        |(bucket, tiles)| Month { bucket: StoredValue::new(bucket), tiles: RwSignal::new(Some(tiles)) };
    shown.months.set(months.into_iter().map(month).collect());
    view! { <Months shown /> }
}

#[component]
fn Months(shown: Shown) -> impl IntoView {
    view! {
        <div class:picking=move || shown.picked.with(|p| !p.is_empty())>
            {shown.months.get_untracked().into_iter().map(|month| view! { <MonthSection shown month /> }).collect_view()}
        </div>
        <Show when=move || shown.open.with(Option::is_some)>
            <Viewer shown />
        </Show>
    }
}

fn row_height() -> f64 {
    if window().inner_width().ok().and_then(|w| w.as_f64()).unwrap_or(1000.0) > 700.0 { 200.0 } else { 118.0 }
}

#[component]
fn MonthSection(shown: Shown, month: Month) -> impl IntoView {
    let section = NodeRef::<Section>::new();
    Effect::new(move |_| {
        let Some(element) = section.get() else { return };
        when_near(&element, move || spawn_local(shown.load(month)));
    });
    let (title, count) = month.bucket.with_value(|b| (month_title(&b.month), b.count));
    // About as high as it will be, so that the scroll bar tells the truth.
    let width = window().inner_width().ok().and_then(|w| w.as_f64()).unwrap_or(1000.0);
    #[expect(clippy::cast_precision_loss, reason = "a guess")]
    let height = (count as f64 * 1.35 * row_height() / width).ceil() * (row_height() + 4.0) + 60.0;
    view! {
        <section class="month" node_ref=section
            style:min-height=move || month.tiles.with(Option::is_none).then(|| format!("{height}px"))>
            <h2>{title}</h2>
            {move || month.tiles.get().map(|tiles| {
                tiles
                    .chunk_by(|a, b| a.local_ms.div_euclid(DAY_MS) == b.local_ms.div_euclid(DAY_MS))
                    .map(|day| view! {
                        <h3>{day_title(day[0].local_ms)}</h3>
                        <div class="grid">
                            {day.iter().map(|tile| view! { <TileButton shown tile=tile.clone() /> }).collect_view()}
                        </div>
                    })
                    .collect_view()
            })}
        </section>
    }
}

/// Runs `act` once, when the element is on the screen or a little way off.
fn when_near(element: &web_sys::Element, act: impl Fn() + 'static) {
    let seen = Closure::<dyn FnMut(js_sys::Array, web_sys::IntersectionObserver)>::new(
        move |entries: js_sys::Array, observer: web_sys::IntersectionObserver| {
            let near =
                |e: JsValue| e.unchecked_into::<web_sys::IntersectionObserverEntry>().is_intersecting();
            if entries.iter().any(near) {
                observer.disconnect();
                act();
            }
        },
    );
    let options = web_sys::IntersectionObserverInit::new();
    options.set_root_margin("900px");
    let callback = seen.into_js_value().unchecked_into();
    if let Ok(observer) = web_sys::IntersectionObserver::new_with_options(&callback, &options) {
        observer.observe(element);
        let observer = send_wrapper::SendWrapper::new(observer);
        on_cleanup(move || observer.disconnect());
    }
}

pub fn duration(ms: u64) -> String {
    let s = ms.div_ceil(1000);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[component]
fn TileButton(shown: Shown, tile: Tile) -> impl IntoView {
    let id = StoredValue::new(tile.id.clone());
    let picked = move || shown.picked.with(|p| id.with_value(|id| p.contains(id)));
    let toggle = move || {
        shown.picked.update(|p| {
            let id = id.get_value();
            if !p.remove(&id) {
                p.insert(id);
            }
        });
    };
    let own = shown.source.with_value(|s| *s == Source::Own);
    let click = move |_| {
        if shown.picked.with_untracked(BTreeSet::is_empty) {
            shown.open.set(Some(id.get_value()));
        } else {
            toggle();
        }
    };
    let key = move |event: leptos::ev::KeyboardEvent| {
        if own && event.key() == "x" {
            toggle();
        }
    };
    let what = if tile.kind == AssetKind::Video { "Video" } else { "Photo" };
    let label =
        format!("{what}, {}, {}", day_title(tile.local_ms), imago_protocol::time::clock(tile.local_ms));
    let ratio = tile.ratio.clamp(0.4, 4.0);
    let style = format!("--ratio:{ratio};--color:#{}", tile.color.as_deref().unwrap_or("8a948f"));
    let badge = match (tile.kind, tile.live) {
        (AssetKind::Video, _) => Some(tile.duration_ms.map_or_else(|| "▶".to_owned(), duration)),
        (_, true) => Some("Live".to_owned()),
        _ => None,
    };
    view! {
        <button class="tile" class:picked=picked style=style aria-label=label.clone() title=label
            on:click=click on:keydown=key>
            {if tile.ready {
                let address = shown.source.with_value(|s| s.address(&tile.id, "thumb"));
                view! { <img src=address loading="lazy" decoding="async" alt="" /> }.into_any()
            } else {
                view! { <span class="none">"No preview"</span> }.into_any()
            }}
            {badge.map(|text| view! { <span class="badge">{text}</span> })}
            {tile.favorite.then(|| view! { <span class="heart">"♥"</span> })}
            {own.then(|| view! {
                <span class="pick" on:click=move |e| { e.stop_propagation(); toggle(); }>
                    {move || picked().then_some("✓")}
                </span>
            })}
        </button>
    }
}

/// What can be done with the photos that are picked.
#[component]
fn Selection(shown: Shown, album: Option<Signal<Option<Album>>>) -> impl IntoView {
    let changes = expect_context::<Changes>();
    let problem = RwSignal::new(None::<String>);
    let adding = RwSignal::new(false);
    let filter = shown.filter.get_value();
    let ids = move || shown.picked.get_untracked().into_iter().collect::<Vec<_>>();
    let act = move |action: BatchAction| {
        spawn_local(async move {
            match api::batch(ids(), action).await {
                Ok(_) => changes.changed(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let delete = move |_| {
        let question = "Delete these for good? This cannot be undone.";
        if window().confirm_with_message(question).unwrap_or(false) {
            act(BatchAction::Delete);
        }
    };
    let take_out = move |_| {
        let Some(album) = album.and_then(|a| a.get_untracked()) else { return };
        spawn_local(async move {
            match api::remove_from_album(&album.id, ids()).await {
                Ok(()) => changes.changed(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let button = move |label: &'static str, action: BatchAction| {
        view! {
            <button on:click=move |_| act(action)>{label}</button>
        }
    };
    let tools = move || {
        if filter.trashed {
            view! {
                {button("Restore", BatchAction::Restore)}
                <button class="danger" on:click=delete>"Delete for good"</button>
            }
            .into_any()
        } else {
            let archive = if filter.archived {
                button("Move to timeline", BatchAction::Unarchive)
            } else {
                button("Archive", BatchAction::Archive)
            };
            let heart = if filter.favorites {
                button("Not a favourite", BatchAction::Unfavorite)
            } else {
                button("Favourite", BatchAction::Favorite)
            };
            let editable = move || album.is_some_and(|a| a.with(|a| a.as_ref().is_some_and(|a| a.can_edit)));
            view! {
                <button on:click=move |_| adding.set(true)>"Add to album"</button>
                <Show when=editable><button on:click=take_out>"Take out of album"</button></Show>
                {heart}
                {archive}
                {button("Move to trash", BatchAction::Trash)}
            }
            .into_any()
        }
    };
    view! {
        <Show when=move || shown.picked.with(|p| !p.is_empty())>
            <div class="selection" role="toolbar" aria-label="Selected photos">
                <span>{move || shown.picked.with(BTreeSet::len)}" selected"</span>
                {tools()}
                <button on:click=move |_| shown.picked.update(BTreeSet::clear)>"Cancel"</button>
                {move || problem.get().map(|e| view! { <span class="error">{e}</span> })}
            </div>
        </Show>
        <Show when=move || adding.get()>
            <AddToAlbum ids=ids() done=move |added: bool| {
                adding.set(false);
                if added {
                    shown.picked.update(BTreeSet::clear);
                }
            } />
        </Show>
    }
}

#[component]
pub fn AddToAlbum(ids: Vec<String>, done: impl Fn(bool) + Copy + Send + Sync + 'static) -> impl IntoView {
    let albums = LocalResource::new(api::albums);
    let problem = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let ids = StoredValue::new(ids);
    let add = move |id: String| {
        spawn_local(async move {
            match api::add_to_album(&id, ids.get_value()).await {
                Ok(_) => done(true),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let create = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        spawn_local(async move {
            match api::add_album(name.get_untracked()).await {
                Ok(album) => add(album.id),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    view! {
        <div class="over" on:click=move |_| done(false)>
            <div class="panel" role="dialog" aria-label="Add to album" on:click=|e| e.stop_propagation()>
                <h1>"Add to album"</h1>
                <form class="bar" style="margin-top:1rem" on:submit=create>
                    <input placeholder="New album" aria-label="New album" autofocus bind:value=name />
                    <button class="main" disabled=move || name.with(|n| n.trim().is_empty())>"Create and add"</button>
                </form>
                {move || problem.get().map(|e| view! { <p class="error">{e}</p> })}
                <ul class="list">
                    {move || albums.get().and_then(Result::ok).map(|albums| {
                        albums
                            .into_iter()
                            .filter(|a| a.can_edit)
                            .map(|a| {
                                let id = a.id.clone();
                                view! {
                                    <li>
                                        <span>{a.name}" "<span class="quiet">{a.count}</span></span>
                                        <button on:click=move |_| add(id.clone())>"Add"</button>
                                    </li>
                                }
                            })
                            .collect_view()
                    })}
                </ul>
                <button on:click=move |_| done(false)>"Cancel"</button>
            </div>
        </div>
    }
}
