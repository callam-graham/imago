use imago_protocol::time::{DAY_MS, month, month_title};
use imago_protocol::{Album, AlbumPatch, Filter, NewShareLink, Role, SetMember};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_navigate, use_params_map};

use crate::grid::{Photos, Source};
use crate::{Changes, Session, api};

#[component]
pub fn AlbumsPage() -> impl IntoView {
    let albums = LocalResource::new(api::albums);
    let navigate = use_navigate();
    let name = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);
    let create = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let navigate = navigate.clone();
        spawn_local(async move {
            match api::add_album(name.get_untracked()).await {
                Ok(album) => navigate(&format!("/albums/{}", album.id), Default::default()),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let me = expect_context::<Session>().0;
    let card = move |a: Album| {
        let shared = me.with_untracked(|me| me.as_ref().is_some_and(|me| me.id != a.owner.id));
        view! {
            <a class="card" href=format!("/albums/{}", a.id)>
                <div class="cover">
                    {a.cover_id.map(|id| view! { <img src=Source::Own.address(&id, "thumb") loading="lazy" alt="" /> })}
                </div>
                <strong>{a.name}</strong>
                <span class="quiet">
                    {a.count}
                    {a.last_ms.map(|ms| format!(" · {}", month_title(&month(ms))))}
                    {shared.then(|| format!(" · from {}", a.owner.name))}
                </span>
            </a>
        }
    };
    view! {
        <div class="bar">
            <h1>"Albums"</h1>
            <span class="space"></span>
            <form class="bar" style="margin:0" on:submit=create>
                <input placeholder="New album" aria-label="New album" bind:value=name />
                <button disabled=move || name.with(|n| n.trim().is_empty())>"Create"</button>
            </form>
            {move || problem.get().map(|e| view! { <span class="error">{e}</span> })}
        </div>
        {move || albums.get().map(|albums| match albums {
            Err(e) => view! { <p class="empty error">{e}</p> }.into_any(),
            Ok(albums) if albums.is_empty() => view! { <p class="empty">"No albums yet."</p> }.into_any(),
            Ok(albums) => view! { <div class="cards">{albums.into_iter().map(card).collect_view()}</div> }.into_any(),
        })}
    }
}

#[component]
pub fn AlbumPage() -> impl IntoView {
    let changes = expect_context::<Changes>();
    let session = expect_context::<Session>();
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|p| p.get("id").unwrap_or_default()));
    let found = LocalResource::new(move || {
        changes.0.track();
        let id = id.get();
        async move { api::album(&id).await }
    });
    let album = Signal::derive(move || found.get().and_then(Result::ok));
    let sharing = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let navigate = use_navigate();
    let delete = StoredValue::new(move || {
        let question = "Delete this album? The photos in it stay in the library.";
        if !window().confirm_with_message(question).unwrap_or(false) {
            return;
        }
        let navigate = navigate.clone();
        spawn_local(async move {
            match api::delete_album(&id.get_untracked()).await {
                Ok(()) => navigate("/albums", Default::default()),
                Err(e) => problem.set(Some(e)),
            }
        });
    });
    let patch = move |patch: AlbumPatch| {
        spawn_local(async move {
            match api::patch_album(&id.get_untracked(), &patch).await {
                Ok(_) => found.refetch(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let filter = Signal::derive(move || Filter { album: Some(id.get()), ..Default::default() });
    let heading = move || {
        album.get().map(|a| {
            let mine = session.0.with(|me| me.as_ref().is_some_and(|me| me.id == a.owner.id));
            if !mine {
                return view! {
                    <h1>{a.name}</h1><span class="quiet">"from "{a.owner.name}" · "{a.description}</span>
                }
                .into_any();
            }
            view! {
                <input aria-label="Name" style="font-size:1.2rem;font-weight:600" prop:value=a.name
                    on:change=move |e| patch(AlbumPatch { name: Some(event_target_value(&e)), ..Default::default() }) />
                <input aria-label="Description" placeholder="Description" prop:value=a.description
                    on:change=move |e| patch(AlbumPatch { description: Some(event_target_value(&e)), ..Default::default() }) />
                <span class="space"></span>
                <button on:click=move |_| sharing.set(true)>"Share"</button>
                <button class="danger" on:click=move |_| delete.with_value(|d| d())>"Delete album"</button>
            }
            .into_any()
        })
    };
    view! {
        <div class="bar">
            {heading}
            {move || problem.get().map(|e| view! { <span class="error">{e}</span> })}
        </div>
        <Photos filter=filter album=album
            empty="Nothing in it yet. Pick photos in the timeline, and choose “Add to album”." />
        <Show when=move || sharing.get()>
            {move || album.get().map(|a| view! { <Sharing album=a close=move || sharing.set(false) changed=move || found.refetch() /> })}
        </Show>
    }
}

#[component]
fn Sharing(
    album: Album,
    close: impl Fn() + Copy + Send + Sync + 'static,
    changed: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let id = StoredValue::new(album.id.clone());
    let users = LocalResource::new(api::users);
    let links = LocalResource::new(api::links);
    let problem = RwSignal::new(None::<String>);
    let (days, originals) = (RwSignal::new("30".to_owned()), RwSignal::new(false));
    let set = move |user_id: String, role: Option<Role>| {
        spawn_local(async move {
            match api::set_member(&id.get_value(), &SetMember { user_id, role }).await {
                Ok(_) => changed(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let add_link = move |_| {
        #[expect(clippy::cast_possible_truncation, reason = "milliseconds since 1970")]
        let now = js_sys::Date::now() as i64;
        let expires_at = days.get_untracked().parse::<i64>().ok().map(|d| now + d * DAY_MS);
        let link =
            NewShareLink { album_id: id.get_value(), expires_at, originals: originals.get_untracked() };
        spawn_local(async move {
            match api::add_link(&link).await {
                Ok(_) => links.refetch(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let remove_link = move |link: String| {
        spawn_local(async move {
            match api::delete_link(&link).await {
                Ok(()) => links.refetch(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let origin = window().location().origin().unwrap_or_default();
    let (owner, members) = (album.owner.id, album.members);
    let people = move || {
        users.get().and_then(Result::ok).unwrap_or_default().into_iter().filter(|u| u.id != owner).map(|user| {
            let role = members.iter().find(|m| m.user.id == user.id).map(|m| m.role);
            let user_id = user.id.clone();
            let choose = move |event| {
                set(user_id.clone(), match event_target_value(&event).as_str() {
                    "viewer" => Some(Role::Viewer),
                    "editor" => Some(Role::Editor),
                    _ => None,
                });
            };
            view! {
                <li>
                    <span>{user.name.clone()}</span>
                    <select aria-label=format!("What {} may do", user.name) on:change=choose>
                        <option value="" selected=role.is_none()>"Cannot see it"</option>
                        <option value="viewer" selected=role == Some(Role::Viewer)>"May look"</option>
                        <option value="editor" selected=role == Some(Role::Editor)>"May add photos"</option>
                    </select>
                </li>
            }
        }).collect_view()
    };
    let made = move || {
        let all = links.get().and_then(Result::ok).unwrap_or_default();
        all.into_iter().filter(|l| l.album_id == id.get_value()).map(|link| {
            let address = format!("{origin}/s/{}", link.key);
            let expires = link.expires_at.map_or("never expires".to_owned(), |t| {
                format!("until {}", imago_protocol::time::day_title(t))
            });
            let link_id = link.id.clone();
            let select_all = |e: web_sys::FocusEvent| event_target::<web_sys::HtmlInputElement>(&e).select();
            view! {
                <li>
                    <span><input readonly aria-label="Link" value=address on:focus=select_all />
                        <br /><span class="quiet">{expires}{link.originals.then_some(", with originals")}</span></span>
                    <button on:click=move |_| remove_link(link_id.clone())>"Remove"</button>
                </li>
            }
        }).collect_view()
    };
    view! {
        <div class="over" on:click=move |_| close()>
            <div class="panel" role="dialog" aria-label="Share album" on:click=|e| e.stop_propagation()>
                <h1>"Share album"</h1>
                <h2>"People here"</h2>
                <Show when=move || users.get().and_then(Result::ok).is_some_and(|u| u.len() < 2)>
                    <p class="quiet">"Nobody else has an account here yet."</p>
                </Show>
                <ul class="list">{people}</ul>
                <h2>"Links"</h2>
                <p class="quiet">"Anyone with a link can look at the album, without an account."</p>
                <ul class="list">{made}</ul>
                <div class="bar">
                    <select aria-label="How long it works" on:change=move |e| days.set(event_target_value(&e))>
                        <option value="7">"For a week"</option>
                        <option value="30" selected>"For 30 days"</option>
                        <option value="">"For ever"</option>
                    </select>
                    <label title="They contain where and when the photos were taken. Videos can only be played with them.">
                        <input type="checkbox" bind:checked=originals />" Originals and videos too"</label>
                    <button class="main" on:click=add_link>"Make a link"</button>
                </div>
                {move || problem.get().map(|e| view! { <p class="error">{e}</p> })}
                <button on:click=move |_| close()>"Done"</button>
            </div>
        </div>
    }
}
