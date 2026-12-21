mod api;

use api::{
    download_cached_image, fetch_app_details, fetch_app_of_the_week, fetch_category,
    fetch_installed_apps, fetch_installed_ids, fetch_popular, is_flathub_enabled,
    is_flatpak_installed, run_shell_streaming, search_apps, AppDetails, AppHit,
};
use gtk4::gdk::Texture;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, ContentFit, CssProvider, Entry,
    FlowBox, Image, Label, Orientation, Picture, PolicyType, ProgressBar, ScrolledWindow,
    SelectionMode, Spinner, Stack, StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

const CSS_LIGHT: &str = include_str!("style_light.css");
const CSS_DARK: &str = include_str!("style_dark.css");
const ICON_STORE: &[u8] = include_bytes!("../../slick-shell/assets/store_app.png");
const ICON_STAR_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_star_sm.png");
const ICON_INSTALLED_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_installed_sm.png");
const ICON_NET_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_net_sm.png");
const ICON_GFX_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_gfx_sm.png");
const ICON_MEDIA_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_media_sm.png");
const ICON_OFFICE_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_office_sm.png");
const ICON_DEV_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_dev_sm.png");
const ICON_UTIL_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_util_sm.png");
const ICON_GAME_SM: &[u8] = include_bytes!("../../slick-shell/assets/store_game_sm.png");

fn theme_file() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/slick".to_string());
    PathBuf::from(home).join(".config/slickos/theme")
}

fn read_theme() -> String {
    fs::read_to_string(theme_file())
        .map(|s| if s.trim() == "light" { "light" } else { "dark" }.to_string())
        .unwrap_or_else(|_| "dark".to_string())
}

#[allow(deprecated)]
fn load_css(provider: &CssProvider, theme: &str) {
    let css = if theme == "dark" { CSS_DARK } else { CSS_LIGHT };
    provider.load_from_data(css);
}

fn image_from_static(bytes: &'static [u8], size: i32) -> Image {
    let img = Image::new();
    img.set_pixel_size(size);
    if let Ok(tex) = Texture::from_bytes(&glib::Bytes::from_static(bytes)) {
        img.set_paintable(Some(&tex));
    }
    img
}

fn is_progress_glyph(c: char) -> bool {
    ('\u{2580}'..='\u{259F}').contains(&c) || matches!(c, '─' | '=' | '[' | ']')
}

fn parse_flatpak_progress(line: &str) -> (String, Option<f64>, String) {
    let trimmed = line.trim();
    let tokens: Vec<&str> = trimmed
        .split_whitespace()
        .filter(|t| !t.chars().any(is_progress_glyph))
        .collect();

    if let Some(pct_idx) = tokens.iter().position(|t| {
        t.strip_suffix('%')
            .and_then(|n| n.parse::<f64>().ok())
            .is_some()
    }) {
        let pct = tokens[pct_idx]
            .strip_suffix('%')
            .and_then(|n| n.parse::<f64>().ok())
            .unwrap_or(0.0);
        let stage = if pct_idx > 0 {
            tokens[..pct_idx].join(" ")
        } else {
            "Working...".to_string()
        };
        let rest = if pct_idx + 1 < tokens.len() {
            format!("{} • {}", tokens[pct_idx], tokens[pct_idx + 1..].join(" "))
        } else {
            tokens[pct_idx].to_string()
        };
        return (stage, Some((pct / 100.0).clamp(0.0, 1.0)), rest);
    }

    (trimmed.to_string(), None, String::new())
}

fn extract_between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let s = haystack.find(start)? + start.len();
    let rest = &haystack[s..];
    let e = rest.find(end)?;
    Some(rest[..e].trim())
}

fn humanize_store_error(raw: &str) -> (String, String) {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("free space") || lower.contains("no space left") || lower.contains("disk quota") {
        let req = extract_between(raw, "requires ", " free space");
        let avail = extract_between(raw, "but only ", " available");
        let detail = match (req, avail) {
            (Some(r), Some(a)) => format!(
                "This app needs {r} of free space, but only {a} is available. Free up some space and try again."
            ),
            _ => "Free up some disk space and try again.".to_string(),
        };
        return ("Not enough disk space".to_string(), detail);
    }
    if lower.contains("could not resolve")
        || lower.contains("failed to connect")
        || lower.contains("network is unreachable")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("timed out")
        || lower.contains("connection reset")
    {
        return (
            "No internet connection".to_string(),
            "Could not reach Flathub. Check your internet connection and try again.".to_string(),
        );
    }
    if lower.contains("public key not found")
        || lower.contains("signature")
        || lower.contains("certificate")
        || lower.contains("trust anchors")
    {
        return (
            "Security verification failed".to_string(),
            "Could not verify the download signature. Try checking your system clock or re-enabling Flathub.".to_string(),
        );
    }
    if lower.contains("nothing matches") || lower.contains("no entry for") {
        return (
            "App not found".to_string(),
            "This app is currently unavailable on Flathub.".to_string(),
        );
    }
    if lower.contains("permission denied") || lower.contains("not allowed") {
        return (
            "Permission denied".to_string(),
            "Administrator permission is required to complete this action.".to_string(),
        );
    }
    let clean = raw
        .rsplit_once(": ")
        .map(|(_, tail)| tail.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
        .to_string();
    ("Something went wrong".to_string(), clean)
}

#[derive(Clone)]
struct ProgressCard {
    container: GtkBox,
    stage: Label,
    stats: Label,
    detail: Label,
    bar: ProgressBar,
}

impl ProgressCard {
    fn new() -> Self {
        let container = GtkBox::new(Orientation::Vertical, 8);
        container.add_css_class("progress-card");
        container.set_halign(Align::Fill);
        container.set_visible(false);

        let top = GtkBox::new(Orientation::Horizontal, 8);
        let stage = Label::new(None);
        stage.add_css_class("progress-stage");
        stage.set_halign(Align::Start);
        stage.set_hexpand(true);
        stage.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let stats = Label::new(None);
        stats.add_css_class("progress-stats");
        stats.set_halign(Align::End);

        top.append(&stage);
        top.append(&stats);
        container.append(&top);

        let detail = Label::new(None);
        detail.add_css_class("progress-detail");
        detail.set_halign(Align::Start);
        detail.set_xalign(0.0);
        detail.set_wrap(true);
        detail.set_visible(false);
        container.append(&detail);

        let bar = ProgressBar::new();
        bar.add_css_class("store-progress");
        bar.set_hexpand(true);
        bar.set_pulse_step(0.12);
        container.append(&bar);

        Self {
            container,
            stage,
            stats,
            detail,
            bar,
        }
    }

    fn start(&self, message: &str) {
        self.container.set_visible(true);
        self.container.remove_css_class("progress-card-error");
        self.stage.remove_css_class("progress-stage-error");
        self.detail.set_visible(false);
        self.bar.set_visible(true);
        self.bar.set_fraction(0.0);
        self.stage.set_wrap(false);
        self.stage.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        self.stage.set_text(message);
        self.stats.set_text("");
    }

    fn update_line(&self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let (stage, frac, stats) = parse_flatpak_progress(trimmed);
        self.stage.set_text(&stage);
        self.stats.set_text(&stats);
        if let Some(f) = frac {
            self.bar.set_fraction(f);
        } else {
            self.bar.pulse();
        }
    }

    fn finish_ok(&self, message: &str) {
        self.container.remove_css_class("progress-card-error");
        self.stage.remove_css_class("progress-stage-error");
        self.detail.set_visible(false);
        self.bar.set_visible(true);
        self.bar.set_fraction(1.0);
        self.stage.set_text(message);
        self.stats.set_text("100%");
    }

    fn finish_err(&self, raw_error: &str) {
        let (title, detail) = humanize_store_error(raw_error);
        self.container.add_css_class("progress-card-error");
        self.stage.add_css_class("progress-stage-error");
        self.bar.set_visible(false);
        self.stage.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        self.stage.set_wrap(true);
        self.stage.set_text(&title);
        self.stats.set_text("");
        self.detail.set_visible(!detail.is_empty());
        self.detail.set_text(&detail);
    }
}

struct YoinkProgress {
    total: usize,
    done: usize,
}

impl YoinkProgress {
    fn new() -> Self {
        Self { total: 0, done: 0 }
    }

    fn apply(&mut self, line: &str, card: &ProgressCard) {
        let t = line.trim();
        if t.is_empty() {
            return;
        }
        if t.starts_with(":: Syncing") {
            card.stage.set_text("Syncing package repository...");
            card.stats.set_text("");
            card.bar.pulse();
            return;
        }
        if let Some(rest) = t.strip_prefix(":: Packages (") {
            if let Some(n_str) = rest.split(')').next() {
                if let Ok(n) = n_str.parse::<usize>() {
                    self.total = n.max(1);
                    self.done = 0;
                    card.stage.set_text("Installing dependencies...");
                    card.stats.set_text(&format!("0/{}", self.total));
                    card.bar.set_fraction(0.05);
                    return;
                }
            }
        }
        if let Some(rest) = t.strip_prefix(":: Installing ") {
            let pkg = rest.split_whitespace().next().unwrap_or(rest);
            let label = if pkg.starts_with("flatpak-") {
                "Installing Flatpak...".to_string()
            } else {
                format!("Installing dependencies ({pkg})...")
            };
            card.stage.set_text(&label);
            if self.total > 0 {
                let idx = (self.done + 1).min(self.total);
                card.stats.set_text(&format!("{idx}/{}", self.total));
                card.bar.set_fraction((self.done as f64 / self.total as f64).clamp(0.05, 0.99));
            } else {
                card.bar.pulse();
            }
            return;
        }
        if t.starts_with("-> ") && self.total > 0 {
            if let Some((_, Some(pct_frac), _)) = Some(parse_flatpak_progress(t)) {
                let overall = ((self.done as f64 + pct_frac) / self.total as f64).clamp(0.05, 0.99);
                let idx = (self.done + 1).min(self.total);
                card.stats
                    .set_text(&format!("{idx}/{} • {}%", self.total, (pct_frac * 100.0).round() as u32));
                card.bar.set_fraction(overall);
            }
            return;
        }
        if t.starts_with("✓ installed ") || t.starts_with("✓ upgraded ") {
            if self.total > 0 {
                self.done = (self.done + 1).min(self.total);
                card.stats.set_text(&format!("{}/{}", self.done, self.total));
                card.bar
                    .set_fraction((self.done as f64 / self.total as f64).clamp(0.05, 1.0));
            }
            return;
        }
        card.stage.set_text(t);
    }
}

fn spawn_async<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    on_done: impl FnOnce(T) + 'static,
) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = work();
        let _ = tx.send(res);
    });
    let mut cb = Some(on_done);
    glib::timeout_add_local(Duration::from_millis(40), move || match rx.try_recv() {
        Ok(val) => {
            if let Some(f) = cb.take() {
                f(val);
            }
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

fn spawn_streaming_task(
    script: String,
    on_line: impl FnMut(String) + 'static,
    on_done: impl FnOnce(Result<(), String>) + 'static,
) {
    enum Msg {
        Line(String),
        Done(Result<(), String>),
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let tx_line = tx.clone();
        let res = run_shell_streaming(&script, move |line| {
            let _ = tx_line.send(Msg::Line(line));
        });
        let _ = tx.send(Msg::Done(res));
    });
    let mut line_cb = on_line;
    let mut done_cb = Some(on_done);
    glib::timeout_add_local(Duration::from_millis(50), move || loop {
        match rx.try_recv() {
            Ok(Msg::Line(l)) => line_cb(l),
            Ok(Msg::Done(r)) => {
                if let Some(f) = done_cb.take() {
                    f(r);
                }
                return glib::ControlFlow::Break;
            }
            Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
        }
    });
}

fn load_image_async(img: &Image, url: String, cache_key: String) {
    let weak = img.downgrade();
    spawn_async(
        move || download_cached_image(&url, &cache_key),
        move |path_opt| {
            if let (Some(path), Some(image)) = (path_opt, weak.upgrade()) {
                if let Ok(tex) = Texture::from_filename(&path) {
                    image.set_paintable(Some(&tex));
                }
            }
        },
    );
}

fn load_picture_async(pic: &Picture, url: String, cache_key: String) {
    let weak = pic.downgrade();
    spawn_async(
        move || download_cached_image(&url, &cache_key),
        move |path_opt| {
            if let (Some(path), Some(picture)) = (path_opt, weak.upgrade()) {
                let file = gio::File::for_path(&path);
                picture.set_file(Some(&file));
            }
        },
    );
}

#[derive(Clone)]
struct StoreCtx {
    installed_ids: Rc<RefCell<HashSet<String>>>,
    query_gen: Rc<Cell<u64>>,
    hero_slot: GtkBox,
    section_lbl: Label,
    flow: FlowBox,
    content_stack: Stack,
    detail_box: GtkBox,
    page_title: Label,
    back_btn: Button,
    active_actions: Rc<RefCell<Option<Rc<RefCell<Option<Box<dyn Fn()>>>>>>>,
    spinner: Spinner,
    status_lbl: Label,
}

impl StoreCtx {
    fn refresh_installed(&self) {
        *self.installed_ids.borrow_mut() = fetch_installed_ids();
    }

    fn clear_grid(&self) {
        while let Some(c) = self.hero_slot.first_child() {
            self.hero_slot.remove(&c);
        }
        self.hero_slot.set_visible(false);
        self.section_lbl.set_visible(false);
        while let Some(child) = self.flow.first_child() {
            self.flow.remove(&child);
        }
    }

    fn show_grid(&self) {
        self.back_btn.set_visible(false);
        self.content_stack.set_visible_child_name("grid");
    }

    fn load_hits(
        &self,
        title: &str,
        show_hero: bool,
        loader: impl FnOnce() -> Result<Vec<AppHit>, String> + Send + 'static,
    ) {
        self.show_grid();
        self.page_title.set_text(title);
        self.clear_grid();
        self.status_lbl.set_text("Loading...");
        self.spinner.set_visible(true);
        self.spinner.start();

        let gen = self.query_gen.get().wrapping_add(1);
        self.query_gen.set(gen);
        let ctx = self.clone();

        spawn_async(
            move || {
                let ids = fetch_installed_ids();
                let hero = if show_hero {
                    fetch_app_of_the_week()
                } else {
                    None
                };
                let res = loader();
                (ids, hero, res)
            },
            move |(ids, hero, res)| {
                if ctx.query_gen.get() != gen {
                    return;
                }
                ctx.spinner.stop();
                ctx.spinner.set_visible(false);
                *ctx.installed_ids.borrow_mut() = ids;
                match res {
                    Ok(hits) => {
                        if hits.is_empty() && hero.is_none() {
                            ctx.status_lbl.set_text("No apps found.");
                        } else {
                            ctx.status_lbl.set_text(&format!("{} apps", hits.len()));
                            if let Some(featured) = hero {
                                ctx.render_hero(featured);
                                ctx.section_lbl.set_text("Popular on Flathub");
                                ctx.section_lbl.set_visible(true);
                            }
                            for hit in hits {
                                ctx.append_card(hit);
                            }
                        }
                    }
                    Err(e) => {
                        ctx.status_lbl.set_text(&format!("Error: {e}"));
                    }
                }
            },
        );
    }

    fn render_hero(&self, hit: AppHit) {
        let hero_btn = Button::new();
        hero_btn.add_css_class("hero-card");

        let row = GtkBox::new(Orientation::Horizontal, 18);
        row.set_valign(Align::Center);

        let icon_img = image_from_static(ICON_STORE, 72);
        if let Some(url) = hit.icon.clone().filter(|u| !u.is_empty()) {
            load_image_async(&icon_img, url, format!("icon_{}", hit.app_id));
        }
        row.append(&icon_img);

        let col = GtkBox::new(Orientation::Vertical, 5);
        col.set_hexpand(true);

        let badge = Label::new(Some("APP OF THE WEEK"));
        badge.add_css_class("hero-badge");
        badge.set_halign(Align::Start);
        col.append(&badge);

        let title = Label::new(Some(&hit.name));
        title.add_css_class("hero-title");
        title.set_halign(Align::Start);
        col.append(&title);

        let sub = Label::new(Some(&hit.summary));
        sub.add_css_class("hero-sub");
        sub.set_halign(Align::Start);
        sub.set_wrap(true);
        col.append(&sub);

        row.append(&col);

        let installed = self.installed_ids.borrow().contains(&hit.app_id);
        let pill = Label::new(Some(if installed { "Installed" } else { "View App" }));
        pill.add_css_class(if installed {
            "badge-installed"
        } else {
            "primary-btn"
        });
        pill.set_valign(Align::Center);
        row.append(&pill);

        hero_btn.set_child(Some(&row));

        let ctx = self.clone();
        let app_id = hit.app_id;
        let name = hit.name;
        hero_btn.connect_clicked(move |_| {
            ctx.open_details(&app_id, &name);
        });

        self.hero_slot.append(&hero_btn);
        self.hero_slot.set_visible(true);
    }

    fn append_card(&self, hit: AppHit) {
        let card_btn = Button::new();
        card_btn.add_css_class("app-card");

        let row = GtkBox::new(Orientation::Horizontal, 14);
        row.set_valign(Align::Center);

        let icon_img = image_from_static(ICON_STORE, 52);
        if let Some(url) = hit.icon.clone().filter(|u| !u.is_empty()) {
            load_image_async(&icon_img, url, format!("icon_{}", hit.app_id));
        }
        row.append(&icon_img);

        let col = GtkBox::new(Orientation::Vertical, 3);
        col.set_hexpand(true);

        let title_row = GtkBox::new(Orientation::Horizontal, 6);
        let name_lbl = Label::new(Some(&hit.name));
        name_lbl.add_css_class("app-name");
        name_lbl.set_halign(Align::Start);
        name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_row.append(&name_lbl);

        if hit.verification_verified.unwrap_or(false) {
            let ver = Label::new(Some("✓"));
            ver.add_css_class("badge-verified");
            ver.set_valign(Align::Center);
            title_row.append(&ver);
        }
        col.append(&title_row);

        if let Some(dev) = &hit.developer_name {
            if !dev.is_empty() {
                let dev_lbl = Label::new(Some(dev));
                dev_lbl.add_css_class("app-dev");
                dev_lbl.set_halign(Align::Start);
                dev_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                col.append(&dev_lbl);
            }
        }

        let sum_lbl = Label::new(Some(&hit.summary));
        sum_lbl.add_css_class("app-summary");
        sum_lbl.set_halign(Align::Start);
        sum_lbl.set_wrap(true);
        sum_lbl.set_lines(2);
        sum_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        col.append(&sum_lbl);

        row.append(&col);

        let installed = self.installed_ids.borrow().contains(&hit.app_id);
        let status_pill = Label::new(Some(if installed { "Installed" } else { "Get" }));
        status_pill.add_css_class(if installed {
            "badge-installed"
        } else {
            "badge-get"
        });
        status_pill.set_valign(Align::Center);
        row.append(&status_pill);

        card_btn.set_child(Some(&row));

        let ctx = self.clone();
        let app_id = hit.app_id.clone();
        let fallback_name = hit.name.clone();
        card_btn.connect_clicked(move |_| {
            ctx.open_details(&app_id, &fallback_name);
        });

        self.flow.insert(&card_btn, -1);
    }

    fn open_details(&self, app_id: &str, fallback_name: &str) {
        while let Some(c) = self.detail_box.first_child() {
            self.detail_box.remove(&c);
        }
        self.back_btn.set_visible(true);
        self.page_title.set_text(fallback_name);
        self.content_stack.set_visible_child_name("details");
        self.spinner.set_visible(true);
        self.spinner.start();
        self.status_lbl.set_text("Loading app details...");

        let ctx = self.clone();
        let id = app_id.to_string();
        spawn_async(
            move || fetch_app_details(&id),
            move |res| {
                ctx.spinner.stop();
                ctx.spinner.set_visible(false);
                ctx.status_lbl.set_text("");
                match res {
                    Ok(details) => ctx.render_details(details),
                    Err(e) => {
                        let err_lbl = Label::new(Some(&format!("Failed to load details: {e}")));
                        err_lbl.add_css_class("app-summary");
                        ctx.detail_box.append(&err_lbl);
                    }
                }
            },
        );
    }

    fn render_details(&self, details: AppDetails) {
        while let Some(c) = self.detail_box.first_child() {
            self.detail_box.remove(&c);
        }
        self.page_title.set_text(&details.name);

        let hero = GtkBox::new(Orientation::Horizontal, 18);
        hero.add_css_class("detail-hero");
        hero.set_valign(Align::Center);

        let icon_img = image_from_static(ICON_STORE, 84);
        if let Some(url) = &details.icon {
            load_image_async(&icon_img, url.clone(), format!("icon_{}", details.id));
        }
        hero.append(&icon_img);

        let meta_col = GtkBox::new(Orientation::Vertical, 4);
        meta_col.set_hexpand(true);
        let title_lbl = Label::new(Some(&details.name));
        title_lbl.add_css_class("detail-title");
        title_lbl.set_halign(Align::Start);
        meta_col.append(&title_lbl);

        let sum_lbl = Label::new(Some(&details.summary));
        sum_lbl.add_css_class("app-summary");
        sum_lbl.set_halign(Align::Start);
        sum_lbl.set_wrap(true);
        meta_col.append(&sum_lbl);

        let id_lbl = Label::new(Some(&details.id));
        id_lbl.add_css_class("app-dev");
        id_lbl.set_halign(Align::Start);
        meta_col.append(&id_lbl);
        hero.append(&meta_col);

        let action_box = GtkBox::new(Orientation::Horizontal, 8);
        action_box.set_valign(Align::Center);
        hero.append(&action_box);

        self.detail_box.append(&hero);

        let meta_strip = GtkBox::new(Orientation::Horizontal, 10);
        meta_strip.set_homogeneous(true);
        let ver_str = details.version.clone().unwrap_or_else(|| "Latest".to_string());
        for (lbl, val) in [
            ("DEVELOPER", details.developer_name.as_str()),
            ("VERSION", ver_str.as_str()),
            ("LICENSE", details.license.as_str()),
            ("SOURCE", "Flathub"),
        ] {
            let tile = GtkBox::new(Orientation::Vertical, 2);
            tile.add_css_class("meta-tile");
            let l = Label::new(Some(lbl));
            l.add_css_class("meta-label");
            l.set_halign(Align::Start);
            let v = Label::new(Some(val));
            v.add_css_class("meta-value");
            v.set_halign(Align::Start);
            v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            tile.append(&l);
            tile.append(&v);
            meta_strip.append(&tile);
        }
        self.detail_box.append(&meta_strip);

        let progress = ProgressCard::new();
        self.detail_box.append(&progress.container);

        let populate_actions: Rc<RefCell<Option<Box<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let populate_weak = Rc::downgrade(&populate_actions);
        let ctx_c = self.clone();
        let details_c = details.clone();
        let action_box_c = action_box.clone();
        let progress_c = progress.clone();

        *populate_actions.borrow_mut() = Some(Box::new(move || {
            while let Some(c) = action_box_c.first_child() {
                action_box_c.remove(&c);
            }
            let installed = ctx_c.installed_ids.borrow().contains(&details_c.id);
            if installed {
                let open_btn = Button::with_label("Open");
                open_btn.add_css_class("primary-btn");
                let run_id = details_c.id.clone();
                open_btn.connect_clicked(move |_| {
                    let _ = Command::new("flatpak").args(["run", &run_id]).spawn();
                });
                action_box_c.append(&open_btn);

                let rm_btn = Button::with_label("Uninstall");
                rm_btn.add_css_class("danger-btn");
                let rm_id = details_c.id.clone();
                let ctx_rm = ctx_c.clone();
                let prog_rm = progress_c.clone();
                let pop_w = populate_weak.clone();
                let rm_btn_c = rm_btn.clone();
                rm_btn.connect_clicked(move |_| {
                    rm_btn_c.set_sensitive(false);
                    prog_rm.start("Uninstalling...");
                    ctx_rm.spinner.set_visible(true);
                    ctx_rm.spinner.start();
                    let script = format!("doas flatpak uninstall -y {rm_id}");
                    let prog_line = prog_rm.clone();
                    let prog_done = prog_rm.clone();
                    let ctx_done = ctx_rm.clone();
                    let pop_done = pop_w.clone();
                    spawn_streaming_task(
                        script,
                        move |line| prog_line.update_line(&line),
                        move |res| {
                            ctx_done.spinner.stop();
                            ctx_done.spinner.set_visible(false);
                            ctx_done.refresh_installed();
                            match res {
                                Ok(()) => prog_done.finish_ok("Uninstalled."),
                                Err(e) => prog_done.finish_err(&e),
                            }
                            if let Some(rc) = pop_done.upgrade() {
                                if let Some(f) = rc.borrow().as_ref() {
                                    f();
                                }
                            }
                        },
                    );
                });
                action_box_c.append(&rm_btn);
            } else {
                let inst_btn = Button::with_label("Install");
                inst_btn.add_css_class("primary-btn");
                let inst_id = details_c.id.clone();
                let ctx_in = ctx_c.clone();
                let prog_in = progress_c.clone();
                let pop_w = populate_weak.clone();
                let inst_btn_c = inst_btn.clone();
                inst_btn.connect_clicked(move |_| {
                    inst_btn_c.set_sensitive(false);
                    inst_btn_c.set_label("Installing...");
                    prog_in.start("Starting Flatpak installation...");
                    ctx_in.spinner.set_visible(true);
                    ctx_in.spinner.start();
                    let script = format!("doas flatpak install -y flathub {inst_id}");
                    let prog_line = prog_in.clone();
                    let prog_done = prog_in.clone();
                    let ctx_done = ctx_in.clone();
                    let pop_done = pop_w.clone();
                    spawn_streaming_task(
                        script,
                        move |line| prog_line.update_line(&line),
                        move |res| {
                            ctx_done.spinner.stop();
                            ctx_done.spinner.set_visible(false);
                            ctx_done.refresh_installed();
                            match res {
                                Ok(()) => prog_done.finish_ok("Installation complete!"),
                                Err(e) => prog_done.finish_err(&e),
                            }
                            if let Some(rc) = pop_done.upgrade() {
                                if let Some(f) = rc.borrow().as_ref() {
                                    f();
                                }
                            }
                        },
                    );
                });
                action_box_c.append(&inst_btn);
            }
        }));

        if let Some(f) = populate_actions.borrow().as_ref() {
            f();
        }
        *self.active_actions.borrow_mut() = Some(populate_actions);

        if !details.screenshots.is_empty() {
            let shot_hdr = Label::new(Some("Screenshots"));
            shot_hdr.add_css_class("section-hdr");
            shot_hdr.set_halign(Align::Start);
            self.detail_box.append(&shot_hdr);

            let shot_scroll = ScrolledWindow::new();
            shot_scroll.set_policy(PolicyType::Automatic, PolicyType::Never);
            shot_scroll.set_min_content_height(242);

            let shot_row = GtkBox::new(Orientation::Horizontal, 14);
            for (idx, url) in details.screenshots.iter().enumerate() {
                let frame = GtkBox::new(Orientation::Vertical, 0);
                frame.add_css_class("screenshot-frame");
                let pic = Picture::new();
                pic.set_content_fit(ContentFit::Contain);
                pic.set_can_shrink(true);
                pic.set_size_request(380, 215);
                load_picture_async(&pic, url.clone(), format!("shot_{}_{}", details.id, idx));
                frame.append(&pic);
                shot_row.append(&frame);
            }
            shot_scroll.set_child(Some(&shot_row));
            self.detail_box.append(&shot_scroll);
        }

        if !details.description.is_empty() {
            let about_card = GtkBox::new(Orientation::Vertical, 8);
            about_card.add_css_class("about-card");

            let desc_hdr = Label::new(Some("About this app"));
            desc_hdr.add_css_class("app-name");
            desc_hdr.set_halign(Align::Start);
            about_card.append(&desc_hdr);

            let desc_lbl = Label::new(Some(&details.description));
            desc_lbl.add_css_class("detail-desc");
            desc_lbl.set_halign(Align::Start);
            desc_lbl.set_wrap(true);
            desc_lbl.set_selectable(true);
            desc_lbl.set_xalign(0.0);
            about_card.append(&desc_lbl);

            self.detail_box.append(&about_card);
        }
    }
}

fn build_onboard_page(
    step_text: &str,
    icon_bytes: &'static [u8],
    title: &str,
    subtitle: &str,
    btn_label: &str,
) -> (GtkBox, Button, Spinner, ProgressCard) {
    let outer = GtkBox::new(Orientation::Vertical, 0);
    outer.set_valign(Align::Center);
    outer.set_halign(Align::Center);
    outer.set_vexpand(true);
    outer.set_hexpand(true);

    let card = GtkBox::new(Orientation::Vertical, 14);
    card.add_css_class("onboard-card");
    card.set_size_request(460, -1);
    card.set_halign(Align::Center);

    let pill = Label::new(Some(step_text));
    pill.add_css_class("step-pill");
    pill.set_halign(Align::Center);
    card.append(&pill);

    let ic = image_from_static(icon_bytes, 68);
    ic.set_halign(Align::Center);
    card.append(&ic);

    let t = Label::new(Some(title));
    t.add_css_class("onboard-title");
    t.set_halign(Align::Center);
    card.append(&t);

    let s = Label::new(Some(subtitle));
    s.add_css_class("onboard-sub");
    s.set_wrap(true);
    s.set_justify(gtk4::Justification::Center);
    s.set_halign(Align::Center);
    card.append(&s);

    let btn_row = GtkBox::new(Orientation::Horizontal, 10);
    btn_row.set_halign(Align::Center);
    let btn = Button::with_label(btn_label);
    btn.add_css_class("primary-btn");
    let spin = Spinner::new();
    spin.set_visible(false);
    btn_row.append(&btn);
    btn_row.append(&spin);
    card.append(&btn_row);

    let progress = ProgressCard::new();
    card.append(&progress.container);

    outer.append(&card);
    (outer, btn, spin, progress)
}

fn build_ui(app: &Application) {
    let provider = CssProvider::new();
    let current_theme = Rc::new(RefCell::new(read_theme()));
    load_css(&provider, &current_theme.borrow());

    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let (mon_w, mon_h) = gtk4::gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_then(|o| o.downcast::<gtk4::gdk::Monitor>().ok())
        .map(|m| {
            let g = m.geometry();
            (g.width().max(800), g.height().max(600))
        })
        .unwrap_or((1280, 720));

    let win = ApplicationWindow::builder()
        .application(app)
        .title("Slick Store")
        .default_width((mon_w * 78 / 100).clamp(760, 1360))
        .default_height((mon_h * 82 / 100).clamp(520, 900))
        .build();
    win.add_css_class("store-win");

    let provider_c = provider.clone();
    let theme_c = Rc::clone(&current_theme);
    let win_c = win.downgrade();
    glib::timeout_add_local(Duration::from_millis(500), move || {
        let t = read_theme();
        if t != *theme_c.borrow() {
            *theme_c.borrow_mut() = t.clone();
            load_css(&provider_c, &t);
            if let Some(w) = win_c.upgrade() {
                w.queue_draw();
            }
        }
        glib::ControlFlow::Continue
    });

    let root_stack = Stack::new();
    root_stack.set_transition_type(StackTransitionType::Crossfade);
    root_stack.set_transition_duration(180);

    let (p_flatpak, btn_flatpak, spin_flatpak, prog_flatpak) = build_onboard_page(
        "STEP 1 OF 2",
        ICON_STORE,
        "Install Flatpak",
        "Flatpak is required to install sandboxed desktop apps on SlickOS. Install it now to continue.",
        "Install Flatpak",
    );
    root_stack.add_named(&p_flatpak, Some("onboard-flatpak"));

    let (p_flathub, btn_flathub, spin_flathub, prog_flathub) = build_onboard_page(
        "STEP 2 OF 2",
        ICON_STORE,
        "Enable Flathub",
        "Flathub is required to browse and install apps in Slick Store.",
        "Enable Flathub",
    );
    root_stack.add_named(&p_flathub, Some("onboard-flathub"));

    let main_hbox = GtkBox::new(Orientation::Horizontal, 0);

    let sidebar = GtkBox::new(Orientation::Vertical, 3);
    sidebar.add_css_class("sidebar");

    let disc_lbl = Label::new(Some("Discover"));
    disc_lbl.add_css_class("side-section");
    disc_lbl.set_halign(Align::Start);
    sidebar.append(&disc_lbl);

    let nav_items: &[(&str, &str, &[u8])] = &[
        ("popular", "Popular", ICON_STAR_SM),
        ("installed", "Installed", ICON_INSTALLED_SM),
        ("Network", "Internet", ICON_NET_SM),
        ("Graphics", "Graphics", ICON_GFX_SM),
        ("AudioVideo", "Audio & Video", ICON_MEDIA_SM),
        ("Office", "Office", ICON_OFFICE_SM),
        ("Development", "Development", ICON_DEV_SM),
        ("Utility", "Utilities", ICON_UTIL_SM),
        ("Game", "Games", ICON_GAME_SM),
    ];

    let mut nav_buttons: Vec<(String, Button)> = Vec::new();
    for (idx, (key, label, icon_b)) in nav_items.iter().enumerate() {
        if idx == 2 {
            let cat_lbl = Label::new(Some("Categories"));
            cat_lbl.add_css_class("side-section");
            cat_lbl.set_halign(Align::Start);
            sidebar.append(&cat_lbl);
        }
        let b = Button::new();
        b.add_css_class("nav-btn");
        let row = GtkBox::new(Orientation::Horizontal, 9);
        row.set_valign(Align::Center);
        row.append(&image_from_static(icon_b, 16));
        let lbl = Label::new(Some(label));
        lbl.set_halign(Align::Start);
        row.append(&lbl);
        b.set_child(Some(&row));

        if idx == 0 {
            b.add_css_class("active");
        }
        sidebar.append(&b);
        nav_buttons.push(((*key).to_string(), b));
    }
    main_hbox.append(&sidebar);

    let right_pane = GtkBox::new(Orientation::Vertical, 0);
    right_pane.add_css_class("right-pane");
    right_pane.set_hexpand(true);
    right_pane.set_vexpand(true);

    let toolbar = GtkBox::new(Orientation::Horizontal, 12);
    toolbar.add_css_class("toolbar");

    let back_btn = Button::with_label("← Back");
    back_btn.add_css_class("pill-btn");
    back_btn.set_visible(false);
    toolbar.append(&back_btn);

    let page_title = Label::new(Some("Popular"));
    page_title.add_css_class("page-title");
    page_title.set_hexpand(true);
    page_title.set_halign(Align::Start);
    toolbar.append(&page_title);

    let spinner = Spinner::new();
    spinner.set_visible(false);
    toolbar.append(&spinner);

    let status_lbl = Label::new(None);
    status_lbl.add_css_class("muted-status");
    toolbar.append(&status_lbl);

    let search_entry = Entry::new();
    search_entry.add_css_class("search-bar");
    search_entry.set_placeholder_text(Some("Search Flathub apps..."));
    toolbar.append(&search_entry);

    right_pane.append(&toolbar);

    let content_stack = Stack::new();
    content_stack.set_vexpand(true);
    content_stack.set_hexpand(true);
    content_stack.set_transition_type(StackTransitionType::Crossfade);
    content_stack.set_transition_duration(120);

    let grid_scroll = ScrolledWindow::new();
    grid_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    grid_scroll.set_vexpand(true);

    let grid_page = GtkBox::new(Orientation::Vertical, 14);
    grid_page.set_margin_top(18);
    grid_page.set_margin_bottom(22);
    grid_page.set_margin_start(22);
    grid_page.set_margin_end(22);

    let hero_slot = GtkBox::new(Orientation::Vertical, 0);
    hero_slot.set_visible(false);
    grid_page.append(&hero_slot);

    let section_lbl = Label::new(None);
    section_lbl.add_css_class("section-hdr");
    section_lbl.set_halign(Align::Start);
    section_lbl.set_visible(false);
    grid_page.append(&section_lbl);

    let flow = FlowBox::new();
    flow.set_valign(Align::Start);
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_min_children_per_line(2);
    flow.set_max_children_per_line(3);
    flow.set_row_spacing(12);
    flow.set_column_spacing(12);
    grid_page.append(&flow);

    grid_scroll.set_child(Some(&grid_page));
    content_stack.add_named(&grid_scroll, Some("grid"));

    let detail_scroll = ScrolledWindow::new();
    detail_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    detail_scroll.set_vexpand(true);

    let detail_box = GtkBox::new(Orientation::Vertical, 16);
    detail_box.set_margin_top(20);
    detail_box.set_margin_bottom(24);
    detail_box.set_margin_start(24);
    detail_box.set_margin_end(24);
    detail_scroll.set_child(Some(&detail_box));
    content_stack.add_named(&detail_scroll, Some("details"));

    right_pane.append(&content_stack);
    main_hbox.append(&right_pane);
    root_stack.add_named(&main_hbox, Some("store-main"));

    let ctx = StoreCtx {
        installed_ids: Rc::new(RefCell::new(HashSet::new())),
        query_gen: Rc::new(Cell::new(0)),
        hero_slot,
        section_lbl,
        flow,
        content_stack,
        detail_box,
        page_title,
        back_btn: back_btn.clone(),
        active_actions: Rc::new(RefCell::new(None)),
        spinner,
        status_lbl,
    };

    let ctx_back = ctx.clone();
    back_btn.connect_clicked(move |_| {
        ctx_back.show_grid();
    });

    let all_nav: Rc<Vec<(String, Button)>> = Rc::new(nav_buttons);
    for (idx, (key, btn)) in all_nav.iter().enumerate() {
        let k = key.clone();
        let label_text = nav_items[idx].1.to_string();
        let all_nav_c = Rc::clone(&all_nav);
        let ctx_c = ctx.clone();
        let b_c = btn.clone();
        btn.connect_clicked(move |_| {
            for (_, other) in all_nav_c.iter() {
                other.remove_css_class("active");
            }
            b_c.add_css_class("active");
            match k.as_str() {
                "popular" => ctx_c.load_hits("Popular", true, fetch_popular),
                "installed" => ctx_c.load_hits("Installed", false, || Ok(fetch_installed_apps())),
                cat => {
                    let cat_owned = cat.to_string();
                    ctx_c.load_hits(&label_text, false, move || fetch_category(&cat_owned));
                }
            }
        });
    }

    let ctx_search = ctx.clone();
    let all_nav_s = Rc::clone(&all_nav);
    search_entry.connect_activate(move |entry| {
        let q = entry.text().trim().to_string();
        if q.is_empty() {
            return;
        }
        for (_, other) in all_nav_s.iter() {
            other.remove_css_class("active");
        }
        let q_c = q.clone();
        ctx_search.load_hits(&format!("Search: {q}"), false, move || search_apps(&q_c));
    });

    let root_c1 = root_stack.clone();
    let ctx_o1 = ctx.clone();
    let btn_f1 = btn_flatpak.clone();
    btn_flatpak.connect_clicked(move |_| {
        btn_f1.set_sensitive(false);
        spin_flatpak.set_visible(true);
        spin_flatpak.start();
        prog_flatpak.start("Syncing package repository...");

        let prog_line = prog_flatpak.clone();
        let prog_done = prog_flatpak.clone();
        let spin_done = spin_flatpak.clone();
        let btn_done = btn_f1.clone();
        let root_done = root_c1.clone();
        let ctx_done = ctx_o1.clone();
        let mut yoink_prog = YoinkProgress::new();

        spawn_streaming_task(
            "doas yoink sync && doas yoink install -y --force flatpak && doas chmod u+s /usr/bin/bwrap"
                .to_string(),
            move |line| {
                yoink_prog.apply(&line, &prog_line);
            },
            move |res| {
                spin_done.stop();
                spin_done.set_visible(false);
                match res {
                    Ok(()) => {
                        prog_done.finish_ok("Flatpak installed!");
                        if is_flathub_enabled() {
                            root_done.set_visible_child_name("store-main");
                            ctx_done.load_hits("Popular", true, fetch_popular);
                        } else {
                            root_done.set_visible_child_name("onboard-flathub");
                        }
                    }
                    Err(e) => {
                        btn_done.set_sensitive(true);
                        prog_done.finish_err(&e);
                    }
                }
            },
        );
    });

    let root_c2 = root_stack.clone();
    let ctx_o2 = ctx.clone();
    let btn_f2 = btn_flathub.clone();
    btn_flathub.connect_clicked(move |_| {
        btn_f2.set_sensitive(false);
        spin_flathub.set_visible(true);
        spin_flathub.start();
        prog_flathub.start("Adding Flathub repository...");

        let prog_line = prog_flathub.clone();
        let prog_done = prog_flathub.clone();
        let spin_done = spin_flathub.clone();
        let btn_done = btn_f2.clone();
        let root_done = root_c2.clone();
        let ctx_done = ctx_o2.clone();

        spawn_streaming_task(
            "doas slick-flathub-init".to_string(),
            move |line| {
                prog_line.update_line(&line);
            },
            move |res| {
                spin_done.stop();
                spin_done.set_visible(false);
                match res {
                    Ok(()) => {
                        prog_done.finish_ok("Flathub enabled!");
                        root_done.set_visible_child_name("store-main");
                        ctx_done.load_hits("Popular", true, fetch_popular);
                    }
                    Err(e) => {
                        btn_done.set_sensitive(true);
                        prog_done.finish_err(&e);
                    }
                }
            },
        );
    });

    if !is_flatpak_installed() {
        root_stack.set_visible_child_name("onboard-flatpak");
    } else if !is_flathub_enabled() {
        root_stack.set_visible_child_name("onboard-flathub");
    } else {
        root_stack.set_visible_child_name("store-main");
        ctx.load_hits("Popular", true, fetch_popular);
    }

    win.set_child(Some(&root_stack));
    win.present();
}

fn main() {
    let app = Application::builder()
        .application_id("org.slickos.Store")
        .build();
    app.connect_activate(build_ui);
    app.run();
}
