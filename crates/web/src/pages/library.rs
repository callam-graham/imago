//! Pages that are a grid and little else.

use imago_protocol::Filter;
use leptos::prelude::*;
use leptos_router::hooks::use_query_map;

use crate::grid::{FixedPhotos, Photos, Source};
use crate::{Changes, api};

/// What the clock on this wall says, as if it were UTC.
fn local_now() -> i64 {
    #[expect(clippy::cast_possible_truncation, reason = "milliseconds since 1970")]
    let now = js_sys::Date::now() as i64;
    #[expect(clippy::cast_possible_truncation, reason = "minutes")]
    let offset = js_sys::Date::new_0().get_timezone_offset() as i64;
    now - offset * 60_000
}

#[component]
pub fn TimelinePage() -> impl IntoView {
    view! {
        <Memories />
        <Photos filter=Signal::stored(Filter::default())
            empty="No photos yet. Upload some, or drop them anywhere on this page." />
    }
}

#[component]
fn Memories() -> impl IntoView {
    let memories = LocalResource::new(|| api::memories(local_now()));
    let open = RwSignal::new(None::<usize>);
    move || {
        let found = memories.get().and_then(Result::ok).filter(|m| !m.is_empty())?;
        let years = |n: i64| if n == 1 { "A year ago".to_owned() } else { format!("{n} years ago") };
        if let Some(memory) = open.get().and_then(|n| found.get(n).cloned()) {
            return Some(
                view! {
                    <div class="bar">
                        <h1>{years(memory.years_ago)}</h1>
                        <button on:click=move |_| open.set(None)>"Back to all photos"</button>
                    </div>
                    <FixedPhotos tiles=memory.tiles source=Source::Own />
                    <hr />
                }
                .into_any(),
            );
        }
        let cards = found.into_iter().enumerate().filter_map(|(n, memory)| {
            let cover = memory.tiles.iter().find(|t| t.ready)?;
            Some(view! {
                <button on:click=move |_| open.set(Some(n))>
                    <img src=Source::Own.address(&cover.id, "thumb") alt="" />
                    <span>{years(memory.years_ago)}</span>
                </button>
            })
        });
        Some(view! { <div class="memories">{cards.collect_view()}</div> }.into_any())
    }
}

#[component]
pub fn SearchPage() -> impl IntoView {
    let query = use_query_map();
    let filter = Memo::new(move |_| {
        query.with(|q| Filter {
            q: Some(q.get("q").unwrap_or_default()),
            city: q.get("city"),
            ..Default::default()
        })
    });
    let title = move || filter.with(|f| f.city.clone().or(f.q.clone()).unwrap_or_default());
    view! {
        <div class="bar"><h1>{title}</h1></div>
        <Photos filter=filter empty="Nothing matches. Search looks at descriptions, tags, places, people, cameras and file names." />
    }
}

#[component]
pub fn FavoritesPage() -> impl IntoView {
    view! {
        <div class="bar"><h1>"Favourites"</h1></div>
        <Photos filter=Signal::stored(Filter { favorites: true, ..Default::default() })
            empty="Nothing here yet. Open a photo and press the heart." />
    }
}

#[component]
pub fn ArchivePage() -> impl IntoView {
    view! {
        <div class="bar"><h1>"Archive"</h1><span class="quiet">"Kept out of the timeline"</span></div>
        <Photos filter=Signal::stored(Filter { archived: true, ..Default::default() }) empty="The archive is empty." />
    }
}

#[component]
pub fn TrashPage() -> impl IntoView {
    let changes = expect_context::<Changes>();
    let problem = RwSignal::new(None::<String>);
    let empty = move |_| {
        if !window().confirm_with_message("Delete everything in the trash for good?").unwrap_or(false) {
            return;
        }
        leptos::task::spawn_local(async move {
            match api::empty_trash().await {
                Ok(_) => changes.changed(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    view! {
        <div class="bar">
            <h1>"Trash"</h1>
            <span class="space"></span>
            {move || problem.get().map(|e| view! { <span class="error">{e}</span> })}
            <button class="danger" on:click=empty>"Empty trash"</button>
        </div>
        <p class="quiet">"Photos in external libraries are only hidden here. Their files are not Imago's to delete."</p>
        <Photos filter=Signal::stored(Filter { trashed: true, ..Default::default() }) empty="The trash is empty." />
    }
}
