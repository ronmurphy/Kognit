//! The Web pane: a reader for documentation, crates and search results,
//! inside Kognit. `web.rs` fetches pages and turns them into Markdown; this
//! is the address bar, the history and the page view.
//!
//! A plain click on a link opens it here; Ctrl+click or a middle click
//! sends it to the system browser, as does the "Browser" button for pages
//! that need JavaScript.

use std::sync::mpsc::{channel, Receiver, Sender};

use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::theme::Palette;
use crate::web::{self, Engine, Page};

/// Starting points shown on an empty pane.
const START: &[(&str, &str)] = &[
    (
        "The Rust standard library",
        "https://doc.rust-lang.org/std/",
    ),
    ("egui on docs.rs", "https://docs.rs/egui/latest/egui/"),
    ("The Rust Book", "https://doc.rust-lang.org/book/"),
    (
        "Rust by Example",
        "https://doc.rust-lang.org/rust-by-example/",
    ),
];

/// The button that hands the page to the user's own browser, for pages
/// that need what this pane has not: scripts, logins, forms that post.
const OPEN_IN_BROWSER: &str = "Open in browser";
const OPEN_IN_BROWSER_TIP: &str = "Open this page in your default web browser \
     (for pages that need JavaScript, a login, or typing into the page)";

/// A fetched page, or why not, tagged with the navigation it answers.
type Reply = (u64, Result<Page, String>);

pub struct WebPane {
    address: String,
    engine: Engine,
    /// Addresses visited, oldest first, and which one is showing.
    history: Vec<String>,
    at: usize,
    page: Option<Page>,
    /// What is typed in each of the page's search boxes (`Page::forms`).
    form_words: Vec<String>,
    error: Option<String>,
    /// The address being fetched.
    loading: Option<String>,
    /// Counts navigations, so a slow page that arrives after the user has
    /// moved on is dropped instead of replacing the newer one.
    generation: u64,
    cache: CommonMarkCache,
    theme_key: u64,
    fetcher: web::Fetcher,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
}

impl Default for WebPane {
    // By hand because a channel and a client have no `Default`.
    fn default() -> Self {
        let (tx, rx) = channel();
        WebPane {
            address: String::new(),
            engine: Engine::default(),
            history: Vec::new(),
            at: 0,
            page: None,
            form_words: Vec::new(),
            error: None,
            loading: None,
            generation: 0,
            cache: CommonMarkCache::default(),
            theme_key: u64::MAX,
            fetcher: web::Fetcher::for_user(),
            tx,
            rx,
        }
    }
}

impl WebPane {
    /// Fetch `url`. `push`: a new step in the history (a click or a typed
    /// address), rather than Back, Forward or Reload.
    fn go(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Runtime, url: String, push: bool) {
        if push {
            if !self.history.is_empty() {
                // Going somewhere new from a page reached with Back drops
                // the pages that were ahead of it, as browsers do.
                self.history.truncate(self.at + 1);
            }
            self.history.push(url.clone());
            self.at = self.history.len() - 1;
        }
        self.address = url.clone();
        self.loading = Some(url.clone());
        self.error = None;
        self.generation += 1;
        let generation = self.generation;
        let (tx, fetcher, ctx) = (self.tx.clone(), self.fetcher.clone(), ctx.clone());
        rt.spawn(async move {
            let result = web::fetch(&fetcher, &url).await;
            let _ = tx.send((generation, result));
            ctx.request_repaint();
        });
    }

    /// Search the web for `terms` and show the results here (the editor's
    /// Look up, F1).
    pub fn look_up(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Runtime, terms: &str) {
        self.engine = Engine::Web;
        self.go(ctx, rt, web::search_url(terms, Engine::Web), true);
    }

    fn receive(&mut self) {
        while let Ok((generation, result)) = self.rx.try_recv() {
            if generation != self.generation {
                continue; // an answer to a navigation the user left
            }
            self.loading = None;
            match result {
                Ok(page) => {
                    // Show where the page ended up (after redirects), but
                    // keep the history entry the user asked for.
                    self.address = page.url.clone();
                    self.form_words = vec![String::new(); page.forms.len()];
                    self.page = Some(page);
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette, rt: &tokio::runtime::Runtime) {
        let ctx = ui.ctx().clone();
        self.receive();
        let mode = crate::theme::code_colors();
        crate::code_theme::ensure_markdown_theme(
            &mut self.cache,
            &mut self.theme_key,
            crate::code_theme::theme_key(mode),
            mode,
        );

        // What to do once the bar is drawn: (address, add to history).
        let mut go: Option<(String, bool)> = None;
        ui.horizontal(|ui| {
            let back = self.at > 0 && !self.history.is_empty();
            let forward = self.at + 1 < self.history.len();
            // Font Awesome arrows and refresh (the embedded Nerd Font).
            if ui
                .add_enabled(back, egui::Button::new("\u{f060}").small())
                .on_hover_text("Back")
                .clicked()
            {
                self.at -= 1;
                go = Some((self.history[self.at].clone(), false));
            }
            if ui
                .add_enabled(forward, egui::Button::new("\u{f061}").small())
                .on_hover_text("Forward")
                .clicked()
            {
                self.at += 1;
                go = Some((self.history[self.at].clone(), false));
            }
            if ui
                .add_enabled(
                    !self.history.is_empty(),
                    egui::Button::new("\u{f021}").small(),
                )
                .on_hover_text("Reload")
                .clicked()
            {
                go = Some((self.history[self.at].clone(), false));
            }
            egui::ComboBox::from_id_salt("web_engine")
                .selected_text(self.engine.label())
                .width(64.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.engine, Engine::Web, "Web")
                        .on_hover_text("Words search the web (DuckDuckGo)");
                    ui.selectable_value(&mut self.engine, Engine::Crates, "Crates")
                        .on_hover_text("Words search crates.io");
                });
            let mut out = egui::TextEdit::singleline(&mut self.address)
                .hint_text("Address, or words to search")
                .desired_width(f32::INFINITY)
                .show(ui);
            // Clicking into the box selects the whole address, as in a
            // browser, so typing replaces it. The cursor lives in the
            // field's saved state, which is written back here.
            if out.response.gained_focus() {
                out.state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::select_all_str(
                        &self.address,
                    )));
                out.state.store(ui.ctx(), out.response.id);
            }
            let field = out.response;
            if field.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !self.address.trim().is_empty()
            {
                go = Some((web::address_to_url(&self.address, self.engine), true));
            }
        });

        // A page that failed to load, or is still loading, can still go to
        // the browser: that is often why it failed (it needs scripts).
        if self.page.is_none() {
            if let Some(url) = self.history.get(self.at) {
                if ui
                    .small_button(OPEN_IN_BROWSER)
                    .on_hover_text(OPEN_IN_BROWSER_TIP)
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
        }
        // The page's title, and what can be done with it.
        if let Some(page) = &self.page {
            ui.horizontal(|ui| {
                if ui
                    .small_button(OPEN_IN_BROWSER)
                    .on_hover_text(OPEN_IN_BROWSER_TIP)
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(&page.url));
                }
                if ui
                    .small_button("Copy")
                    .on_hover_text("Copy the page as Markdown, e.g. to paste into the chat")
                    .clicked()
                {
                    ctx.copy_text(format!("<{}>\n\n{}", page.url, page.markdown));
                }
                ui.add(egui::Label::new(egui::RichText::new(&page.title).strong()).truncate())
                    .on_hover_text(&page.url);
            });
        }
        // The page's search boxes. The Markdown view has no forms, so each
        // is drawn here: words and Enter (or the button) go where the form
        // would have sent them.
        if let Some(page) = &self.page {
            for (form, words) in page.forms.iter().zip(self.form_words.iter_mut()) {
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(words)
                            .hint_text(&form.hint)
                            .desired_width(240.0),
                    );
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let host = form.host();
                    let button = ui
                        .add_enabled(
                            !words.trim().is_empty(),
                            egui::Button::new("Search").small(),
                        )
                        .on_hover_text(format!("Search {host} (this page's own search box)"))
                        .clicked();
                    if (enter || button) && !words.trim().is_empty() {
                        go = Some((form.url_for(words.trim()), true));
                    }
                });
            }
        }
        if let Some(url) = &self.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.add(egui::Label::new(egui::RichText::new(url).color(p.muted)).truncate());
            });
        }
        if let Some(e) = &self.error {
            ui.colored_label(p.err, e);
        }
        ui.separator();

        let mut clicked: Option<String> = None;
        // A new id per navigation starts each page at the top.
        egui::ScrollArea::vertical()
            .id_salt(("web_page", self.generation))
            .auto_shrink([false, false])
            .show(ui, |ui| match &self.page {
                Some(page) => {
                    // A link click asks egui to open the URL in the browser;
                    // take back the requests this page made, so a plain
                    // click opens the link here. Ctrl+click and middle click
                    // ask for a "new tab", which is left to the browser.
                    let before = ctx.output(|o| o.commands.len());
                    CommonMarkViewer::new()
                        .syntax_theme_dark(crate::code_theme::DARK_TM)
                        .syntax_theme_light(crate::code_theme::LIGHT_TM)
                        .show(ui, &mut self.cache, &page.markdown);
                    ctx.output_mut(|o| {
                        let start = before.min(o.commands.len());
                        for cmd in o.commands.split_off(start) {
                            match cmd {
                                egui::OutputCommand::OpenUrl(open) if !open.new_tab => {
                                    clicked = Some(open.url);
                                }
                                other => o.commands.push(other),
                            }
                        }
                    });
                }
                None if self.loading.is_none() => {
                    ui.label(
                        egui::RichText::new(
                            "Type an address, or words to search the web or crates.io. \
                             Pages are shown as text, without a browser engine.",
                        )
                        .color(p.muted),
                    );
                    ui.add_space(6.0);
                    for (label, url) in START {
                        if ui.link(*label).on_hover_text(*url).clicked() {
                            clicked = Some((*url).to_owned());
                        }
                    }
                }
                None => {}
            });

        if let Some(href) = clicked {
            let base = self.page.as_ref().map(|p| p.url.as_str()).unwrap_or("");
            match web::resolve(base, &href) {
                // A link to a part of the same page: nothing to fetch.
                Some(url) if same_page(base, &url) => {}
                Some(url) => go = Some((url, true)),
                // mailto: and the like go to the system.
                None => ctx.open_url(egui::OpenUrl::new_tab(href)),
            }
        }
        if let Some((url, push)) = go {
            self.go(&ctx, rt, url, push);
        }
    }
}

/// The same address apart from the `#fragment`.
fn same_page(a: &str, b: &str) -> bool {
    let strip = |s: &str| s.split('#').next().unwrap_or("").to_owned();
    !a.is_empty() && strip(a) == strip(b) && b.contains('#')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_of_the_same_page_are_not_fetched() {
        assert!(same_page("https://a.org/x", "https://a.org/x#part"));
        assert!(!same_page("https://a.org/x", "https://a.org/y#part"));
        assert!(!same_page("https://a.org/x", "https://a.org/x"));
    }
}
