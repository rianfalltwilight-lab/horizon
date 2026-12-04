//! The pack update panel of a Horizon instance's settings: what its source offers, update now,
//! settle a conflict. And, while the game runs, the next version downloaded ahead.
use super::*;
use horizon_launcher::instances::Instance;
use horizon_launcher::pack_updates::{self, Answer};

/// What the panel shows, while the instance's sheet is open.
#[derive(Default)]
pub(super) struct Panel {
    /// The source's answer to the last check.
    pub(super) offer: Option<Result<rekindle_pack_sync::Available, String>>,
    /// Checking or updating: the step it is on.
    pub(super) busy: Option<String>,
    /// What the last update did, or why it stopped.
    pub(super) done: Option<Result<Vec<String>, String>>,
}

/// The update address on the clipboard, if it holds one: web addresses, one per line.
fn clipboard_address(cx: &App) -> Option<String> {
    let text = match horizon_launcher::desktop_seams::clipboard_file() {
        Some(file) => std::fs::read_to_string(file).ok()?,
        None => cx.read_from_clipboard()?.text()?,
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let web = |l: &&str| {
        (l.starts_with("https://") || l.starts_with("http://")) && !l.contains(char::is_whitespace)
    };
    (!lines.is_empty() && lines.len() <= 5 && lines.iter().all(web)).then(|| lines.join("\n"))
}

impl Launcher {
    /// "From an update source" in the new instance dialog: a Horizon instance whose address is
    /// typed (or taken from the clipboard, when it holds one).
    pub(super) fn start_from_source(&mut self, cx: &mut Context<Self>) {
        self.pick_kind(new_instance::NewKind::Horizon, cx);
        if let Some(d) = &mut self.instances.dialog {
            d.from_source = true;
        }
        if self
            .servers
            .value(servers_page::Field::PackSource)
            .trim()
            .is_empty()
        {
            if let Some(address) = clipboard_address(cx) {
                self.servers
                    .text(servers_page::Field::PackSource)
                    .set(address);
            }
        }
        self.servers.focus_soon = Some(servers_page::Field::PackSource);
    }

    /// "From an update source" with `addresses` filled in: a dropped address file, or a
    /// `rekindle://` link. The player still presses Create.
    pub(super) fn add_from_addresses(
        &mut self,
        addresses: String,
        keys: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.open_instance_dialog(None);
        if let Some(d) = &mut self.instances.dialog {
            d.pack_keys = keys;
        }
        self.servers
            .text(servers_page::Field::PackSource)
            .set(addresses);
        self.start_from_source(cx);
    }

    /// Takes the `rekindle://` links clicked while the launcher runs (and the one that started
    /// it), for as long as `window` is open: each opens "From an update source", in front.
    pub(super) fn watch_links(window: gpui::AnyWindowHandle, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let inbox = horizon_launcher::pack_links::inbox();
            // Held for the window's life; another launcher's window may hold it first.
            let mut held = None;
            loop {
                if held.is_none() {
                    held = horizon_launcher::pack_links::hold(&inbox);
                }
                if held.is_some() {
                    for link in horizon_launcher::pack_links::take(&inbox) {
                        let shown = this.update(cx, |this, cx| {
                            this.add_from_addresses(link.addresses, link.keys, cx);
                            cx.defer(move |cx| {
                                cx.activate(true);
                                let _ = window.update(cx, |_, window, _| window.activate_window());
                            });
                            cx.notify();
                        });
                        if shown.is_err() {
                            return;
                        }
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                if this.update(cx, |_, _| ()).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// The open sheet's panel, when it is `id`'s.
    fn pack_panel_of(&mut self, id: &str) -> Option<&mut Panel> {
        self.instances
            .dialog
            .as_mut()
            .filter(|d| d.editing.as_deref() == Some(id))
            .map(|d| &mut d.pack)
    }

    /// Whether `id`'s game runs or is starting: its files are not changed under it.
    pub(super) fn pack_in_use(&self, id: &str) -> bool {
        self.client_run.as_ref().is_some_and(|(run, _)| run == id)
            || self.starting_instance.as_deref() == Some(id)
    }

    /// Asks `instance`'s source what it offers.
    pub(super) fn check_pack(&mut self, instance: &Instance) {
        let Some(panel) = self.pack_panel_of(&instance.id) else {
            return;
        };
        panel.busy = Some(tr("Checking for updates…").to_string());
        panel.done = None;
        let (id, home) = (instance.id.clone(), instance.home.clone());
        let configured = pack_updates::configured(instance);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let offer = rekindle_pack_sync::check(&home, &configured)
                .map_err(|e| pack_updates::describe(&e));
            let _ = tx.send(Msg::PackPanel(id, Answer::Checked(offer)));
        });
    }

    /// Updates `instance`'s pack now, taking the pack's copy of each of `take`.
    pub(super) fn update_pack(&mut self, instance: &Instance, take: Vec<String>) {
        if self.pack_in_use(&instance.id) {
            if let Some(panel) = self.pack_panel_of(&instance.id) {
                panel.done = Some(Err(
                    tr("Close the game first: its files are in use.").to_string()
                ));
            }
            return;
        }
        let Some(panel) = self.pack_panel_of(&instance.id) else {
            return;
        };
        panel.busy = Some(tr("Checking the pack for updates…").to_string());
        panel.done = None;
        let (id, instance) = (instance.id.clone(), instance.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let say = |step: String| {
                let _ = tx.send(Msg::PackPanel(id.clone(), Answer::Step(step)));
            };
            let done = pack_updates::sync_taking(&instance, &take, &say).map(|report| {
                report
                    .as_ref()
                    .map(pack_updates::summary)
                    .unwrap_or_default()
            });
            let _ = tx.send(Msg::PackPanel(id.clone(), Answer::Updated(done)));
            // What the source offers now, so the panel shows the new version and no conflict.
            let offer =
                rekindle_pack_sync::check(&instance.home, &pack_updates::configured(&instance))
                    .map_err(|e| pack_updates::describe(&e));
            let _ = tx.send(Msg::PackPanel(id, Answer::Checked(offer)));
        });
    }

    /// An answer for `id`'s panel; dropped when its sheet has closed.
    pub(super) fn pack_answer(&mut self, id: &str, answer: Answer) {
        let Some(panel) = self.pack_panel_of(id) else {
            return;
        };
        match answer {
            Answer::Step(step) => panel.busy = Some(step),
            Answer::Checked(offer) => {
                panel.offer = Some(offer);
                panel.busy = None;
            }
            Answer::Updated(done) => {
                panel.done = Some(done);
                panel.busy = None;
            }
        }
    }

    /// While `id`'s game runs, downloads its pack's next version ahead, to install at the next
    /// Play; says so when there was one.
    pub(super) fn prefetch_pack(&self, id: &str) {
        let Some(instance) = self
            .instances
            .list
            .iter()
            .find(|i| i.id == id && pack_updates::follows(i))
            .cloned()
        else {
            return;
        };
        std::thread::spawn(move || {
            let configured = pack_updates::configured(&instance);
            if let Ok(ready) = rekindle_pack_sync::prefetch(&instance.home, &configured) {
                if ready.files > 0 {
                    crate::glass_toast::say(trf(
                        "{pack} {version} is downloaded. It installs when you next press Play.",
                        &[("pack", &ready.pack_name), ("version", &ready.version)],
                    ));
                }
            }
        });
    }
}
