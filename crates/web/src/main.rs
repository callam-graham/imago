//! The web interface: plain HTML drawn in the browser by Rust, without JavaScript of our own.

mod api;
mod grid;
mod pages;
mod upload;
mod viewer;

use imago_protocol::User;
use leptos::prelude::*;
use leptos_router::components::{A, Route, Router, Routes};
use leptos_router::hooks::{use_location, use_navigate, use_query_map};
use leptos_router::path;

/// Who is signed in. Pages below the sign-in can rely on there being someone.
#[derive(Clone, Copy)]
pub struct Session(pub RwSignal<Option<User>>);

/// Raised when photos have come or gone, for the grids to look again.
#[derive(Clone, Copy)]
pub struct Changes(pub RwSignal<u32>);

impl Changes {
    pub fn changed(self) {
        self.0.update(|n| *n += 1);
    }
}

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    provide_context(Session(RwSignal::new(None)));
    provide_context(Changes(RwSignal::new(0)));
    view! {
        <Router>
            <Root />
        </Router>
    }
}

/// An album someone was sent a link to needs no account; everything else does.
#[component]
fn Root() -> impl IntoView {
    let path = use_location().pathname;
    let shared = Memo::new(move |_| path.with(|p| p.starts_with("/s/")));
    view! {
        <Show when=move || shared.get() fallback=Inside>
            <Routes fallback=|| ()>
                <Route path=path!("/s/:key") view=pages::shared::SharedPage />
            </Routes>
        </Show>
    }
}

#[component]
fn Inside() -> impl IntoView {
    let session = expect_context::<Session>();
    // Asks the server once; afterwards the sign-in page and sign-out set the session.
    let checked = LocalResource::new(move || async move {
        if let Ok(user) = api::me().await {
            session.0.set(Some(user));
        }
    });
    view! {
        <Show when=move || checked.get().is_some()>
            <Show when=move || session.0.with(Option::is_some) fallback=pages::login::LoginPage>
                <Shell />
            </Show>
        </Show>
    }
}

#[component]
fn Shell() -> impl IntoView {
    provide_context(upload::Uploads::new());
    view! {
        <Header />
        <main>
            <Routes fallback=|| view! { <p class="empty">"There is nothing here."</p> }>
                <Route path=path!("/") view=pages::library::TimelinePage />
                <Route path=path!("/search") view=pages::library::SearchPage />
                <Route path=path!("/favorites") view=pages::library::FavoritesPage />
                <Route path=path!("/archive") view=pages::library::ArchivePage />
                <Route path=path!("/trash") view=pages::library::TrashPage />
                <Route path=path!("/places") view=pages::people::PlacesPage />
                <Route path=path!("/people") view=pages::people::PeoplePage />
                <Route path=path!("/people/:id") view=pages::people::PersonPage />
                <Route path=path!("/albums") view=pages::albums::AlbumsPage />
                <Route path=path!("/albums/:id") view=pages::albums::AlbumPage />
                <Route path=path!("/settings") view=pages::settings::SettingsPage />
            </Routes>
        </main>
        <upload::Progress />
    }
}

#[component]
fn Header() -> impl IntoView {
    let query = use_query_map();
    let navigate = use_navigate();
    let words = NodeRef::<leptos::html::Input>::new();
    let search = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let text = words.get().map(|i| i.value()).unwrap_or_default();
        let filter = imago_protocol::Filter { q: Some(text.trim().to_owned()), ..Default::default() };
        navigate(&format!("/search{}", api::query(&filter)), Default::default());
    };
    view! {
        <header class="top">
            <a class="name" href="/"><img src="/icon.svg" width="26" height="26" alt="" />"Imago"</a>
            <nav aria-label="Library">
                <A href="/" exact=true>"Photos"</A>
                <A href="/albums">"Albums"</A>
                <A href="/people">"People"</A>
                <A href="/places">"Places"</A>
                <A href="/favorites">"Favourites"</A>
                <A href="/archive">"Archive"</A>
                <A href="/trash">"Trash"</A>
                <A href="/settings">"Settings"</A>
            </nav>
            <form role="search" on:submit=search>
                <input type="search" placeholder="Search" aria-label="Search" node_ref=words
                    prop:value=move || query.with(|q| q.get("q").unwrap_or_default()) />
            </form>
            <upload::UploadButton />
        </header>
    }
}
