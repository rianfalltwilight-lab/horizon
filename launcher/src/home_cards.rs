//! Home's own cards (`horizon_launcher::custom_home`): drawn under the home banner, and the
//! Settings row that picks where they come from.
use super::*;
use horizon_launcher::custom_home::{self, Action, Block, Source};

impl Launcher {
    /// Reads the cards again from the source the settings name, off the window's thread.
    pub(crate) fn fetch_home_cards(&mut self) {
        let source = self.settings.home_cards.clone();
        self.home_cards_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::HomeCards(custom_home::load(&source)));
        });
    }

    /// The cards, two to a row where they fit; None when there are none.
    pub(crate) fn home_cards_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let home = self.home_cards.as_ref().filter(|h| !h.cards.is_empty())?;
        let mut grid = div().flex().flex_wrap().gap(px(16.));
        for (i, card) in home.cards.iter().enumerate() {
            let tint = if card.accent { t.accent } else { t.ink };
            let mut head = div().flex().items_center().gap(px(10.));
            if let Some(icon) = card.icon {
                head = head.child(blocks::icon(
                    icon,
                    18.,
                    if card.accent { t.accent } else { t.muted },
                ));
            }
            head = head.child(
                text(theme::HEADING)
                    .text_color(tint)
                    .child(card.title.clone()),
            );
            let mut body = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_size(px(theme::UI.px))
                .line_height(px(21.))
                .text_color(t.ink_soft);
            for block in &card.blocks {
                body = body.child(match block {
                    Block::Text(text) => div().child(text.clone()),
                    Block::List(items) => {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children(items.iter().map(|item| {
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_none().mt(px(8.)).size(px(5.)).bg(tint))
                                    .child(div().flex_1().min_w_0().child(item.clone()))
                            }))
                    }
                });
            }
            let mut buttons = div().flex().flex_wrap().gap(px(8.));
            for (j, b) in card.buttons.iter().enumerate() {
                let kind = if card.accent && j == 0 {
                    Kind::Primary
                } else {
                    Kind::Secondary
                };
                let action = b.action.clone();
                buttons = buttons.child(
                    button(
                        SharedString::from(format!("home-card-{i}-{j}")),
                        b.label.clone(),
                        kind,
                        &t,
                    )
                    .on_click(move |_, _, cx| match &action {
                        Action::Open(url) => cx.open_url(url),
                        Action::Copy(text) => {
                            copy_to_clipboard(cx, gpui::ClipboardItem::new_string(text.clone()))
                        }
                    }),
                );
            }
            let mut plate = plate(&t)
                .flex()
                .flex_col()
                .gap(px(12.))
                .flex_1()
                .min_w(px(320.))
                .p(px(20.))
                .child(head)
                .child(body);
            if !card.buttons.is_empty() {
                plate = plate.child(buttons.mt(px(4.)));
            }
            if card.accent {
                plate = plate.border_t(px(4.)).border_color(t.accent);
            }
            grid = grid.child(plate);
        }
        let _ = cx;
        Some(grid)
    }

    /// Settings' Home page row: where the cards come from, the address or the file, and Reload.
    pub(crate) fn home_cards_row(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let source = self.settings.home_cards.clone();
        let choice = |id: &'static str, label: &'static str, to: Source, on: bool| {
            button(id, label, if on { Kind::Primary } else { Kind::Ghost }, &t).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Source::File = to {
                        if let Err(e) = custom_home::create_own_file() {
                            this.home_cards_error = Some(e);
                        }
                    }
                    let to = match &to {
                        // The address typed last, kept in the field while another source is on.
                        Source::Url(_) => Source::Url(this.home_url_input.text().trim().to_owned()),
                        other => other.clone(),
                    };
                    this.settings.home_cards = to;
                    this.save_settings();
                    this.home_cards = None;
                    this.home_cards_error = None;
                    this.fetch_home_cards();
                    cx.notify();
                }),
            )
        };
        let mut actions = div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .child(choice(
                "home-cards-rekindle",
                "Rekindle",
                Source::Rekindle,
                source == Source::Rekindle,
            ))
            .child(choice(
                "home-cards-file",
                "My file",
                Source::File,
                source == Source::File,
            ))
            .child(choice(
                "home-cards-url",
                "Address",
                Source::Url(String::new()),
                matches!(source, Source::Url(_)),
            ))
            .child(choice(
                "home-cards-off",
                "Off",
                Source::Off,
                source == Source::Off,
            ));
        if source != Source::Off {
            actions = actions.child(
                button(
                    "home-cards-reload",
                    if self.home_cards_loading {
                        "Loading…"
                    } else {
                        "Reload"
                    },
                    Kind::Secondary,
                    &t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.fetch_home_cards();
                    cx.notify();
                })),
            );
        }
        if source == Source::File {
            actions = actions.child(
                button("home-cards-edit", "Open the file", Kind::Secondary, &t).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        match custom_home::create_own_file() {
                            Ok(path) => crate::glass_toast::open(cx, &path),
                            Err(e) => this.home_cards_error = Some(e),
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        let said = match &source {
            Source::Rekindle => tr("Announcements from 复活企划, under the home banner."),
            Source::File => tr("Your own cards, from home.toml in the launcher's folder. Edit it, then press Reload."),
            Source::Url(_) => tr("Cards from a home.toml at an address, kept for when you're offline."),
            Source::Off => tr("No cards under the home banner."),
        };
        let mut detail = div().flex().flex_col().gap(px(8.)).child(said.to_string());
        if matches!(source, Source::Url(_)) {
            detail = detail.child(self.home_url_field(cx));
        }
        detail = detail.children(
            self.home_cards_error
                .clone()
                .map(|e| div().text_color(t.danger).child(e)),
        );
        index_row(
            0,
            tr("Home page"),
            Some(detail.into_any_element()),
            Some(actions.into_any_element()),
            &t,
        )
    }

    /// The address field: Enter (or leaving it) reads the cards from what it holds.
    fn home_url_field(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let focused = self.home_url_focused;
        let placeholder = tr("https://…/home.toml");
        let field = div()
            .id("home-url")
            .track_focus(&self.home_url_focus)
            .flex()
            .items_center()
            .w(px(360.))
            .h(px(30.))
            .px(px(12.))
            .overflow_hidden()
            .border_2()
            .border_color(if focused { t.accent } else { t.outline })
            .bg(t.well)
            .font_family(theme::MONO)
            .text_size(px(12.))
            .cursor_text()
            .child(if glass_ui::flat() {
                line_edit::content_in_width(&self.home_url_input, &t, focused, placeholder)
            } else {
                line_edit::content_with(
                    &self.home_url_input,
                    &t,
                    focused,
                    false,
                    false,
                    placeholder.into(),
                )
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.home_url_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.home_url_input, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Escape => window.blur(cx),
                    line_edit::Key::Enter => {
                        this.settings.home_cards =
                            Source::Url(this.home_url_input.text().trim().to_owned());
                        this.save_settings();
                        this.home_cards_error = None;
                        this.fetch_home_cards();
                        window.blur(cx);
                    }
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        line_edit::mouse(field, cx, |this| &mut this.home_url_input)
    }
}
