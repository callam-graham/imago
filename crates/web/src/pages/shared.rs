//! What someone with a link sees.

use leptos::prelude::*;
use leptos_router::hooks::use_params_map;

use crate::api;
use crate::grid::{FixedPhotos, Source};

#[component]
pub fn SharedPage() -> impl IntoView {
    let params = use_params_map();
    let key = Memo::new(move |_| params.with(|p| p.get("key").unwrap_or_default()));
    let album = LocalResource::new(move || {
        let key = key.get();
        async move { api::shared(&key).await }
    });
    view! {
        <main>
            {move || album.get().map(|album| match album {
                Err(_) => view! { <p class="empty">"This link does not open anything any more."</p> }.into_any(),
                Ok(album) => view! {
                    <h1>{album.name}</h1>
                    <p class="quiet">{album.description}</p>
                    <FixedPhotos tiles=album.tiles source=Source::Shared(key.get_untracked(), album.originals) />
                }.into_any(),
            })}
        </main>
    }
}
