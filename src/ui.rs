//! Finestres GTK4 + libadwaita. Segueixen automàticament el mode clar/fosc
//! i el color d'accent del sistema (AdwStyleManager).

use adw::prelude::*;
use chrono::{DateTime, Local, Utc};
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;

use crate::graph::Meeting;

const CSS: &str = r#"
.meeting-icon {
    background-color: var(--accent-bg-color);
    color: var(--accent-fg-color);
    border-radius: 999px;
    padding: 14px;
}
.meeting-icon.urgent {
    background-color: var(--warning-bg-color, var(--accent-bg-color));
    color: var(--warning-fg-color, var(--accent-fg-color));
}
.countdown {
    font-weight: 800;
    font-size: 0.9em;
    letter-spacing: 0.04em;
    text-transform: uppercase;
}
.preview-card {
    padding: 12px 14px;
}
.device-code {
    font-family: monospace;
    font-size: 2.2em;
    font-weight: 800;
    letter-spacing: 0.15em;
    padding: 10px 22px;
}
"#;

pub fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

static TEAMS_APP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_teams_app(enabled: bool) {
    TEAMS_APP.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Converteix un enllaç web de Teams al format `msteams://` que entenen
/// teams-for-linux i l'app oficial. `None` si no és un enllaç de reunió de Teams.
pub fn teams_app_uri(url: &str) -> Option<String> {
    let rest = url.trim().strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let host_ok = matches!(
        host.to_ascii_lowercase().as_str(),
        "teams.microsoft.com" | "teams.live.com" | "teams.cloud.microsoft"
    );
    let path_ok = path.starts_with("meet/") || path.starts_with("l/");
    (host_ok && path_ok).then(|| format!("msteams://{host}/{path}"))
}

/// Obre l'enllaç d'una reunió: les de Teams a l'aplicació de Teams instal·lada
/// (gestor de `msteams:`, p. ex. teams-for-linux); la resta, al navegador.
pub fn open_join(url: &str) {
    if TEAMS_APP.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(app_uri) = teams_app_uri(url)
        && let Some(app) = gtk::gio::AppInfo::default_for_uri_scheme("msteams")
    {
        match app.launch_uris(&[app_uri.as_str()], None::<&gtk::gio::AppLaunchContext>) {
            Ok(()) => return,
            Err(e) => eprintln!("No s'ha pogut obrir {}: {e}", app.name()),
        }
    }
    open_uri(url);
}

pub fn open_uri(uri: &str) {
    if let Err(e) = gtk::gio::AppInfo::launch_default_for_uri(uri, None::<&gtk::gio::AppLaunchContext>) {
        eprintln!("No s'ha pogut obrir {uri}: {e}");
    }
}

fn add_escape_to_close(win: &adw::Window) {
    let keys = gtk::EventControllerKey::new();
    let w = win.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            if let Some(w) = w.upgrade() {
                w.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
}

// ---------- Formatació ----------

pub fn fmt_time(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%H:%M").to_string()
}

pub fn fmt_day(t: DateTime<Utc>) -> String {
    let d = t.with_timezone(&Local).date_naive();
    let today = Local::now().date_naive();
    if d == today {
        "Avui".into()
    } else if Some(d) == today.succ_opt() {
        "Demà".into()
    } else {
        d.format("%d/%m/%Y").to_string()
    }
}

pub fn fmt_range(m: &Meeting) -> String {
    format!("{} · {} – {}", fmt_day(m.start), fmt_time(m.start), fmt_time(m.end))
}

/// Minuts que falten, arrodonits cap amunt (9:01 → «10 min»).
pub fn minutes_left(secs: i64) -> i64 {
    (secs + 59).div_euclid(60)
}

pub fn countdown_text(secs: i64) -> String {
    if secs > 90 {
        format!("Comença d'aquí a {} min", minutes_left(secs))
    } else if secs > 0 {
        format!("Comença d'aquí a {secs} s")
    } else if secs > -60 {
        "Comença ara".into()
    } else {
        format!("Va començar fa {} min", -secs / 60)
    }
}

fn attendees_summary(list: &[String]) -> String {
    match list.len() {
        0 => String::new(),
        1..=3 => list.join(", "),
        n => format!("{}, {} i {} més", list[0], list[1], n - 2),
    }
}

// ---------- Finestra d'avís ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertAction {
    /// Tanca la finestra; tornarà a avisar al proper llindar.
    RemindLater,
    /// No tornis a avisar d'aquesta reunió.
    Dismiss,
    /// L'usuari s'ha unit a la reunió (implica Dismiss).
    Joined,
}

pub struct AlertWindow {
    pub window: adw::Window,
    countdown: gtk::Label,
    icon: gtk::Image,
    meeting: RefCell<Meeting>,
}

impl AlertWindow {
    pub fn new(
        app: &adw::Application,
        meeting: &Meeting,
        on_action: impl Fn(AlertAction) + 'static,
    ) -> Rc<Self> {
        let on_action: Rc<dyn Fn(AlertAction)> = Rc::new(on_action);
        // Evita disparar RemindLater quan es tanca per una altra acció.
        let decided = Rc::new(std::cell::Cell::new(false));

        let window = adw::Window::builder()
            .application(app)
            .title("Reunió propera")
            .default_width(500)
            .resizable(false)
            .icon_name("appointment-soon-symbolic")
            .build();

        let header = adw::HeaderBar::builder().show_title(false).build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(24)
            .margin_end(24)
            .margin_bottom(24)
            .build();

        // Capçalera: icona + compte enrere + títol
        let hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let icon = gtk::Image::builder()
            .icon_name("appointment-soon-symbolic")
            .pixel_size(32)
            .valign(gtk::Align::Start)
            .css_classes(["meeting-icon"])
            .build();
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 4);
        titles.set_hexpand(true);
        let countdown = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["countdown", "accent"])
            .build();
        let subject = gtk::Label::builder()
            .label(&meeting.subject)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(34)
            .selectable(true)
            .css_classes(["title-2"])
            .build();
        let when = gtk::Label::builder()
            .label(fmt_range(meeting))
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();
        titles.append(&countdown);
        titles.append(&subject);
        titles.append(&when);
        hero.append(&icon);
        hero.append(&titles);
        content.append(&hero);

        // Detalls
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let add_row = |title: &str, value: &str, icon: &str| {
            if value.trim().is_empty() {
                return;
            }
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(glib::markup_escape_text(value).as_str())
                .subtitle_selectable(true)
                .css_classes(["property"])
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            list.append(&row);
        };
        add_row("Organitzador", &meeting.organizer, "avatar-default-symbolic");
        add_row("Ubicació", &meeting.location, "mark-location-symbolic");
        if !meeting.attendees.is_empty() {
            add_row(
                &format!("Assistents ({})", meeting.attendees.len()),
                &attendees_summary(&meeting.attendees),
                "system-users-symbolic",
            );
        }
        if meeting.join_url.is_some() {
            add_row("En línia", "Reunió de Teams / videoconferència", "camera-video-symbolic");
        }
        if list.first_child().is_some() {
            content.append(&list);
        }

        // Resum (bodyPreview)
        if !meeting.preview.is_empty() {
            let label = gtk::Label::builder()
                .label(&meeting.preview)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(6)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .selectable(true)
                .css_classes(["preview-card", "card"])
                .build();
            content.append(&label);
        }

        // Botons
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .margin_top(6)
            .build();
        let dismiss = gtk::Button::builder()
            .label("No m'avisis més")
            .tooltip_text("Cancel·la els avisos restants d'aquesta reunió")
            .css_classes(["pill"])
            .build();
        buttons.append(&dismiss);

        let primary_url = meeting.join_url.clone().or_else(|| meeting.web_link.clone());
        let is_join = meeting.join_url.is_some();
        if let Some(url) = primary_url {
            let join = gtk::Button::builder()
                .label(if is_join { "Uneix-te a la reunió" } else { "Obre a Outlook" })
                .css_classes(["pill", "suggested-action"])
                .build();
            let w = window.downgrade();
            let (act, dec) = (on_action.clone(), decided.clone());
            join.connect_clicked(move |_| {
                if is_join {
                    open_join(&url);
                } else {
                    open_uri(&url);
                }
                dec.set(true);
                act(if is_join { AlertAction::Joined } else { AlertAction::Dismiss });
                if let Some(w) = w.upgrade() {
                    w.close();
                }
            });
            buttons.append(&join);
            window.set_default_widget(Some(&join));
        }
        content.append(&buttons);

        // Accions secundàries
        let secondary = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk::Align::Center)
            .build();
        let later = gtk::Button::builder()
            .label("Recorda-m'ho més tard")
            .css_classes(["flat"])
            .build();
        secondary.append(&later);
        if is_join && let Some(link) = meeting.web_link.clone() {
            let outlook = gtk::Button::builder()
                .label("Obre a Outlook")
                .css_classes(["flat"])
                .build();
            outlook.connect_clicked(move |_| open_uri(&link));
            secondary.append(&outlook);
        }
        content.append(&secondary);

        {
            let w = window.downgrade();
            let (act, dec) = (on_action.clone(), decided.clone());
            dismiss.connect_clicked(move |_| {
                dec.set(true);
                act(AlertAction::Dismiss);
                if let Some(w) = w.upgrade() {
                    w.close();
                }
            });
        }
        {
            let w = window.downgrade();
            later.connect_clicked(move |_| {
                if let Some(w) = w.upgrade() {
                    w.close();
                }
            });
        }
        {
            let (act, dec) = (on_action.clone(), decided.clone());
            window.connect_close_request(move |_| {
                if !dec.get() {
                    act(AlertAction::RemindLater);
                }
                glib::Propagation::Proceed
            });
        }

        toolbar.set_content(Some(&content));
        window.set_content(Some(&toolbar));
        add_escape_to_close(&window);

        let this = Rc::new(Self {
            window,
            countdown,
            icon,
            meeting: RefCell::new(meeting.clone()),
        });
        this.tick(Utc::now());
        this
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn update_meeting(&self, m: &Meeting) {
        *self.meeting.borrow_mut() = m.clone();
    }

    pub fn tick(&self, now: DateTime<Utc>) {
        let secs = (self.meeting.borrow().start - now).num_seconds();
        self.countdown.set_label(&countdown_text(secs));
        let urgent = secs <= 5 * 60;
        if urgent {
            self.icon.add_css_class("urgent");
            self.countdown.remove_css_class("accent");
            self.countdown.add_css_class("warning");
        }
        self.window.set_title(Some(&format!(
            "{} – {}",
            countdown_text(secs),
            self.meeting.borrow().subject
        )));
    }
}

// ---------- Inici de sessió (device code) ----------

pub struct LoginWindow {
    pub window: adw::Window,
}

impl LoginWindow {
    pub fn new(
        app: &adw::Application,
        user_code: &str,
        verification_uri: &str,
        on_cancel: impl Fn() + 'static,
    ) -> Self {
        let window = adw::Window::builder()
            .application(app)
            .title("Inicia la sessió")
            .default_width(460)
            .resizable(false)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());

        let page = adw::StatusPage::builder()
            .icon_name("dialog-password-symbolic")
            .title("Connecta amb Microsoft 365")
            .description(format!(
                "Obre <a href=\"{0}\">{0}</a> i introdueix aquest codi per donar accés de lectura al teu calendari.",
                glib::markup_escape_text(verification_uri)
            ))
            .build();

        let inner = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let code = gtk::Label::builder()
            .label(user_code)
            .selectable(true)
            .halign(gtk::Align::Center)
            .css_classes(["device-code", "card"])
            .build();
        let button = gtk::Button::builder()
            .label("Copia el codi i obre el navegador")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let waiting = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .halign(gtk::Align::Center)
            .build();
        waiting.append(&adw::Spinner::new());
        waiting.append(
            &gtk::Label::builder()
                .label("Esperant la confirmació…")
                .css_classes(["dim-label"])
                .build(),
        );
        inner.append(&code);
        inner.append(&button);
        inner.append(&waiting);
        page.set_child(Some(&inner));

        let (code_s, uri_s) = (user_code.to_string(), verification_uri.to_string());
        button.connect_clicked(move |b| {
            b.display().clipboard().set_text(&code_s);
            open_uri(&uri_s);
        });

        window.connect_close_request(move |_| {
            on_cancel();
            glib::Propagation::Proceed
        });

        toolbar.set_content(Some(&page));
        window.set_content(Some(&toolbar));
        add_escape_to_close(&window);
        window.present();
        Self { window }
    }

    /// Tanca sense cridar `on_cancel`.
    pub fn finish(&self) {
        self.window.set_visible(false);
        self.window.destroy();
    }
}

// ---------- Agenda ----------

pub fn show_agenda(
    app: &adw::Application,
    meetings: &[Meeting],
    status: &str,
    on_open: impl Fn(String) + 'static,
) -> adw::Window {
    let window = adw::Window::builder()
        .application(app)
        .title("Properes reunions")
        .default_width(480)
        .default_height(560)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let now = Utc::now();
    let upcoming: Vec<&Meeting> = meetings.iter().filter(|m| m.end > now).collect();

    if upcoming.is_empty() {
        let page = adw::StatusPage::builder()
            .icon_name("x-office-calendar-symbolic")
            .title("Cap reunió propera")
            .description(glib::markup_escape_text(status).as_str())
            .build();
        toolbar.set_content(Some(&page));
    } else {
        let page = adw::PreferencesPage::new();
        let mut current_day = String::new();
        let mut group: Option<adw::PreferencesGroup> = None;
        let on_open = Rc::new(on_open);
        for m in upcoming {
            let day = fmt_day(m.start);
            if day != current_day || group.is_none() {
                let g = adw::PreferencesGroup::builder().title(&day).build();
                page.add(&g);
                group = Some(g);
                current_day = day;
            }
            let mut subtitle = format!("{} – {}", fmt_time(m.start), fmt_time(m.end));
            if !m.location.is_empty() {
                subtitle.push_str(" · ");
                subtitle.push_str(&m.location);
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&m.subject).as_str())
                .subtitle(glib::markup_escape_text(&subtitle).as_str())
                .activatable(true)
                .build();
            let icon = if m.is_cancelled {
                "appointment-missed-symbolic"
            } else if m.join_url.is_some() {
                "camera-video-symbolic"
            } else {
                "x-office-calendar-symbolic"
            };
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            if m.is_cancelled || m.response == "declined" {
                row.add_css_class("dim-label");
            }
            let key = m.key();
            let cb = on_open.clone();
            row.connect_activated(move |_| cb(key.clone()));
            group.as_ref().unwrap().add(&row);
        }
        let footer = adw::PreferencesGroup::builder()
            .description(glib::markup_escape_text(status).as_str())
            .build();
        page.add(&footer);
        toolbar.set_content(Some(&page));
    }

    window.set_content(Some(&toolbar));
    add_escape_to_close(&window);
    window.present();
    window
}

#[cfg(test)]
mod tests {
    use super::teams_app_uri;

    #[test]
    fn teams_links() {
        assert_eq!(
            teams_app_uri("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0?context=%7b%7d").as_deref(),
            Some("msteams://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0?context=%7b%7d")
        );
        assert_eq!(
            teams_app_uri("https://teams.microsoft.com/meet/123456789?p=abc").as_deref(),
            Some("msteams://teams.microsoft.com/meet/123456789?p=abc")
        );
        assert_eq!(teams_app_uri("https://zoom.us/j/123"), None);
        assert_eq!(teams_app_uri("https://teams.microsoft.com/v2/"), None);
    }
}
