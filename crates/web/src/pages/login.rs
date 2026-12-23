use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{Session, api};

#[component]
pub fn LoginPage() -> impl IntoView {
    let session = expect_context::<Session>();
    let (name, password) = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    let (busy, problem) = (RwSignal::new(false), RwSignal::new(None::<String>));
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        busy.set(true);
        spawn_local(async move {
            match api::login(name.get_untracked(), password.get_untracked()).await {
                Ok(user) => session.0.set(Some(user)),
                Err(e) => {
                    problem.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    view! {
        <form class="login stack" on:submit=submit>
            <h1><img src="/icon.svg" width="56" height="56" alt="" />"Imago"</h1>
            <label>"Name"<input autocomplete="username" autocapitalize="none" autofocus required bind:value=name /></label>
            <label>"Password"
                <input type="password" autocomplete="current-password" required bind:value=password /></label>
            {move || problem.get().map(|e| view! { <span class="error" role="alert">{e}</span> })}
            <button class="main" disabled=move || busy.get()>"Sign in"</button>
        </form>
    }
}
