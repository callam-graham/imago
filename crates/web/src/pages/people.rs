use imago_protocol::{Filter, Person, PersonPatch};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_params_map;

use crate::grid::{Photos, Source};
use crate::{Changes, api};

#[component]
pub fn PeoplePage() -> impl IntoView {
    let people = LocalResource::new(api::people);
    let all = RwSignal::new(false);
    let card = |p: Person| {
        view! {
            <a class="card" href=format!("/people/{}", p.id)>
                <div class="cover"><img src=format!("/api/people/{}/face", p.id) loading="lazy" alt="" /></div>
                <strong>{if p.name.is_empty() { "Unnamed".to_owned() } else { p.name }}</strong>
                <span class="quiet">{p.count}</span>
            </a>
        }
    };
    view! {
        <div class="bar">
            <h1>"People"</h1>
            <span class="space"></span>
            <label><input type="checkbox" bind:checked=all />" Hidden too"</label>
        </div>
        {move || people.get().map(|people| match people {
            Err(e) => view! { <p class="empty error">{e}</p> }.into_any(),
            Ok(people) => {
                let people: Vec<_> = people.into_iter().filter(|p| p.count > 0 && (all.get() || !p.hidden)).collect();
                if people.is_empty() {
                    view! {
                        <p class="empty">"Nobody yet. People come with an import from Immich; finding faces in new photos is still to be built."</p>
                    }.into_any()
                } else {
                    view! { <div class="cards people">{people.into_iter().map(card).collect_view()}</div> }.into_any()
                }
            }
        })}
    }
}

#[component]
pub fn PersonPage() -> impl IntoView {
    let changes = expect_context::<Changes>();
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|p| p.get("id").unwrap_or_default()));
    let person = LocalResource::new(move || {
        let id = id.get();
        async move { api::person(&id).await }
    });
    let others = LocalResource::new(api::people);
    let problem = RwSignal::new(None::<String>);
    let patch = move |patch: PersonPatch| {
        spawn_local(async move {
            match api::patch_person(&id.get_untracked(), &patch).await {
                Ok(_) => person.refetch(),
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let merge = move |event: web_sys::Event| {
        let other = event_target_value(&event);
        let question = "Make these two the same person? This cannot be undone.";
        if other.is_empty() || !window().confirm_with_message(question).unwrap_or(false) {
            return;
        }
        spawn_local(async move {
            match api::merge_people(&id.get_untracked(), vec![other]).await {
                Ok(_) => {
                    others.refetch();
                    changes.changed();
                }
                Err(e) => problem.set(Some(e)),
            }
        });
    };
    let filter = Signal::derive(move || Filter { person: Some(id.get()), ..Default::default() });
    view! {
        <div class="bar">
            {move || person.get().and_then(Result::ok).map(|p| view! {
                <input aria-label="Name" placeholder="Who is this?" prop:value=p.name.clone()
                    on:change=move |e| patch(PersonPatch { name: Some(event_target_value(&e)), ..Default::default() }) />
                <button on:click=move |_| patch(PersonPatch { hidden: Some(!p.hidden), ..Default::default() })>
                    {if p.hidden { "Show among people" } else { "Hide" }}
                </button>
                <select aria-label="Same person as" on:change=merge>
                    <option value="">"Same person as…"</option>
                    {others.get().and_then(Result::ok).unwrap_or_default().into_iter()
                        .filter(|o| o.id != p.id && !o.name.is_empty())
                        .map(|o| view! { <option value=o.id>{o.name}</option> }).collect_view()}
                </select>
            })}
            {move || problem.get().map(|e| view! { <span class="error">{e}</span> })}
        </div>
        <Photos filter=filter empty="No photos of them." />
    }
}

#[component]
pub fn PlacesPage() -> impl IntoView {
    let cities = LocalResource::new(api::cities);
    view! {
        <div class="bar"><h1>"Places"</h1></div>
        {move || cities.get().map(|cities| match cities {
            Err(e) => view! { <p class="empty error">{e}</p> }.into_any(),
            Ok(cities) if cities.is_empty() => view! {
                <p class="empty">"No places yet. Their names come with an import from Immich; naming the places of new photos is still to be built."</p>
            }.into_any(),
            Ok(cities) => view! {
                <div class="cards">
                    {cities.into_iter().map(|c| {
                        let filter = Filter { city: Some(c.name.clone()), ..Default::default() };
                        view! {
                            <a class="card" href=format!("/search{}", api::query(&filter))>
                                <div class="cover"><img src=Source::Own.address(&c.cover_id, "thumb") loading="lazy" alt="" /></div>
                                <strong>{c.name}</strong>
                                <span class="quiet">{c.count}</span>
                            </a>
                        }
                    }).collect_view()}
                </div>
            }.into_any(),
        })}
    }
}
