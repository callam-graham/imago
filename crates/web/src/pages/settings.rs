use imago_protocol::{NewUser, PasswordChange};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::viewer::bytes;
use crate::{Session, api};

#[component]
pub fn SettingsPage() -> impl IntoView {
    let session = expect_context::<Session>();
    let stats = LocalResource::new(api::stats);
    let admin = move || session.0.with(|u| u.as_ref().is_some_and(|u| u.admin));
    let sign_out = move |_| {
        spawn_local(async move {
            if api::logout().await.is_ok() {
                session.0.set(None);
            }
        });
    };
    view! {
        <div class="settings">
            <div class="bar">
                <h1>{move || session.0.with(|u| u.as_ref().map(|u| u.name.clone()))}</h1>
                <span class="space"></span>
                <button on:click=sign_out>"Sign out"</button>
            </div>
            {move || stats.get().and_then(Result::ok).map(|s| view! {
                <p>{format!("{} photos and {} videos, {}.", s.photos, s.videos, bytes(s.bytes))}
                    {(s.pending > 0).then(|| format!(" {} previews are being made.", s.pending))}
                    {(s.failed > 0).then(|| format!(" {} files have no preview.", s.failed))}</p>
            })}
            <Password />
            <Show when=admin><Users /></Show>
        </div>
    }
}

#[component]
fn Password() -> impl IntoView {
    let (current, new) = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    let result = RwSignal::new(None::<Result<(), String>>);
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        spawn_local(async move {
            let change = PasswordChange { current: current.get_untracked(), new: new.get_untracked() };
            let changed = api::change_password(&change).await;
            if changed.is_ok() {
                current.set(String::new());
                new.set(String::new());
            }
            result.set(Some(changed));
        });
    };
    view! {
        <h2>"Password"</h2>
        <form class="stack" on:submit=submit>
            <label>"Current password"
                <input type="password" autocomplete="current-password" required bind:value=current /></label>
            <label>"New password"
                <input type="password" autocomplete="new-password" minlength="8" required bind:value=new /></label>
            <div><button>"Change password"</button></div>
            {move || result.get().map(|r| match r {
                Ok(()) => view! { <span role="status">"Changed. Other devices have to sign in again."</span> }.into_any(),
                Err(e) => view! { <span class="error" role="alert">{e}</span> }.into_any(),
            })}
        </form>
    }
}

#[component]
fn Users() -> impl IntoView {
    let session = expect_context::<Session>();
    let users = LocalResource::new(api::users);
    let (name, password, admin) =
        (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(false));
    let problem = RwSignal::new(None::<String>);
    let scanning = RwSignal::new(false);
    let add = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        spawn_local(async move {
            let user = NewUser {
                name: name.get_untracked(),
                password: password.get_untracked(),
                admin: admin.get_untracked(),
            };
            match api::add_user(&user).await {
                Ok(_) => {
                    name.set(String::new());
                    password.set(String::new());
                    problem.set(None);
                    users.refetch();
                }
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let remove = move |id: String| {
        if !window().confirm_with_message("Delete this user and their albums?").unwrap_or(false) {
            return;
        }
        spawn_local(async move {
            match api::delete_user(&id).await {
                Ok(()) => users.refetch(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let scan = move |_| spawn_local(async move { scanning.set(api::scan().await.is_ok()) });
    view! {
        <h2>"Users"</h2>
        <ul class="list">
            {move || users.get().and_then(Result::ok).unwrap_or_default().into_iter().map(|user| {
                let me = session.0.with(|me| me.as_ref().is_some_and(|me| me.id == user.id));
                let id = user.id.clone();
                view! {
                    <li>
                        <span>{user.name}{user.admin.then_some(" (administrator)")}</span>
                        {(!me).then(|| view! { <button class="danger" on:click=move |_| remove(id.clone())>"Delete"</button> })}
                    </li>
                }
            }).collect_view()}
        </ul>
        <form class="stack" on:submit=add>
            <label>"Name"<input required maxlength="64" autocomplete="off" bind:value=name /></label>
            <label>"Password"<input type="password" autocomplete="new-password" minlength="8" required bind:value=password /></label>
            <label class="check"><input type="checkbox" bind:checked=admin />"Administrator"</label>
            <div><button>"Add user"</button></div>
            {move || problem.get().map(|e| view! { <span class="error" role="alert">{e}</span> })}
        </form>
        <h2>"External libraries"</h2>
        <p class="quiet">"Directories the server was started with are looked through every few hours."</p>
        <button on:click=scan disabled=move || scanning.get()>
            {move || if scanning.get() { "Looking through them…" } else { "Look through them now" }}
        </button>
    }
}
