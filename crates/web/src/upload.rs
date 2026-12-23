//! Uploads from the browser, one file after another.

use std::collections::VecDeque;

use leptos::prelude::*;
use leptos::task::spawn_local;
use send_wrapper::SendWrapper;

use crate::{Changes, api};

#[derive(Clone, Copy)]
pub struct Uploads {
    queue: RwSignal<VecDeque<SendWrapper<web_sys::File>>>,
    busy: RwSignal<bool>,
    total: RwSignal<usize>,
    done: RwSignal<usize>,
    duplicates: RwSignal<usize>,
    problems: RwSignal<Vec<String>>,
    changes: Changes,
}

impl Uploads {
    pub fn new() -> Self {
        Self {
            queue: RwSignal::default(),
            busy: RwSignal::new(false),
            total: RwSignal::new(0),
            done: RwSignal::new(0),
            duplicates: RwSignal::new(0),
            problems: RwSignal::default(),
            changes: expect_context(),
        }
    }

    fn clear(self) {
        self.total.set(0);
        self.done.set(0);
        self.duplicates.set(0);
        self.problems.set(Vec::new());
    }

    pub fn add(self, files: Option<web_sys::FileList>) {
        let files: Vec<_> =
            files.map(|f| (0..f.length()).filter_map(|n| f.get(n)).collect()).unwrap_or_default();
        if files.is_empty() {
            return;
        }
        if !self.busy.get_untracked() {
            self.clear();
        }
        self.total.update(|t| *t += files.len());
        self.queue.update(|q| q.extend(files.into_iter().map(SendWrapper::new)));
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        spawn_local(async move {
            while let Some(file) = self.queue.try_update(VecDeque::pop_front).flatten() {
                match api::upload(&file).await {
                    Ok(uploaded) if uploaded.duplicate => self.duplicates.update(|d| *d += 1),
                    Ok(_) => {}
                    Err(e) => self.problems.update(|p| p.push(format!("{}: {e}", file.name()))),
                }
                self.done.update(|d| *d += 1);
            }
            self.busy.set(false);
            self.changes.changed();
        });
    }
}

#[component]
pub fn UploadButton() -> impl IntoView {
    let uploads = expect_context::<Uploads>();
    let input = NodeRef::<leptos::html::Input>::new();
    // Files can be dropped anywhere.
    let over = window_event_listener(leptos::ev::dragover, |event| event.prevent_default());
    let drop = window_event_listener(leptos::ev::drop, move |event| {
        event.prevent_default();
        uploads.add(event.data_transfer().and_then(|d| d.files()));
    });
    on_cleanup(move || {
        over.remove();
        drop.remove();
    });
    view! {
        <input type="file" multiple accept="image/*,video/*,.heic,.dng" hidden node_ref=input
            on:change=move |_| {
                if let Some(input) = input.get() {
                    uploads.add(input.files());
                    input.set_value("");
                }
            } />
        <button on:click=move |_| if let Some(input) = input.get() { input.click() }>"Upload"</button>
    }
}

#[component]
pub fn Progress() -> impl IntoView {
    let u = expect_context::<Uploads>();
    view! {
        <Show when=move || { u.total.get() > 0 }>
            <div class="uploads" role="status">
                <Show when=move || u.busy.get() fallback=move || view! {
                    <span>{move || format!("{} uploaded", u.done.get() - u.duplicates.get() - u.problems.with(Vec::len))}
                        {move || (u.duplicates.get() > 0).then(|| format!(", {} already here", u.duplicates.get()))}</span>
                }>
                    <span>{move || format!("Uploading {} of {}", u.done.get() + 1, u.total.get())}</span>
                    <progress max=move || u.total.get() value=move || u.done.get()></progress>
                </Show>
                {move || u.problems.get().into_iter().map(|p| view! { <p class="error">{p}</p> }).collect_view()}
                <Show when=move || !u.busy.get()>" "<button on:click=move |_| u.clear()>"Close"</button></Show>
            </div>
        </Show>
    }
}
