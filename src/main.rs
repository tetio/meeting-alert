mod auth;
mod config;
mod graph;
mod ics;
mod tray;
mod ui;

use adw::prelude::*;
use anyhow::anyhow;
use chrono::{DateTime, Duration, Utc};
use gtk::{gio, glib};
use ksni::TrayMethods;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;

use auth::{Auth, AuthError};
use graph::{FetchError, Meeting};
use tray::{MeetingTray, TrayAction, TrayState};

const APP_ID: &str = "net.portic.MeetingAlert";

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("No s'ha pogut crear el runtime de Tokio")
    })
}

fn flatten<T>(r: Result<anyhow::Result<T>, tokio::task::JoinError>) -> anyhow::Result<T> {
    r.map_err(|e| anyhow!("{e}"))?
}

type SharedAuth = Arc<Mutex<Option<Auth>>>;

async fn sync(auth: SharedAuth, http: reqwest::Client, hours: i64) -> Result<Vec<Meeting>, AuthError> {
    let mut guard = auth.lock().await;
    let a = guard
        .as_mut()
        .ok_or_else(|| AuthError::Other(anyhow!("Autenticació no inicialitzada")))?;
    for attempt in 0..2 {
        let token = a.token().await?;
        match graph::fetch_meetings(&http, &token, hours).await {
            Ok(m) => return Ok(m),
            Err(FetchError::Unauthorized) if attempt == 0 => a.invalidate(),
            Err(FetchError::Unauthorized) => return Err(AuthError::LoginRequired),
            Err(FetchError::Other(e)) => return Err(AuthError::Other(e)),
        }
    }
    Err(AuthError::LoginRequired)
}

struct App {
    app: adw::Application,
    cfg: config::Config,
    http: reqwest::Client,
    auth: SharedAuth,
    auth_desc: RefCell<String>,
    demo: bool,

    meetings: RefCell<Vec<Meeting>>,
    fired: RefCell<HashSet<(String, u32)>>,
    dismissed: RefCell<HashSet<String>>,
    alerts: RefCell<HashMap<String, Rc<ui::AlertWindow>>>,
    agenda: RefCell<Option<adw::Window>>,

    refreshing: Cell<bool>,
    login_window: RefCell<Option<ui::LoginWindow>>,
    login_starting: Cell<bool>,
    login_needed: Cell<bool>,
    login_declined: Cell<bool>,
    error: RefCell<Option<String>>,
    last_sync: Cell<Option<DateTime<Utc>>>,

    tray: RefCell<Option<ksni::Handle<MeetingTray>>>,
    tray_state: RefCell<Option<TrayState>>,
    _hold: gio::ApplicationHoldGuard,
}

impl App {
    fn start(app: &adw::Application, demo: bool, logout: bool) -> Rc<Self> {
        ui::load_css();
        let (cfg, cfg_error) = match config::load() {
            Ok(c) => (c, None),
            Err(e) => (config::Config::default(), Some(format!("{e:#}"))),
        };
        let http = reqwest::Client::builder()
            .user_agent(concat!("meeting-alert/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("client HTTP");

        let this = Rc::new(Self {
            app: app.clone(),
            cfg,
            http,
            auth: Arc::new(Mutex::new(None)),
            auth_desc: RefCell::new(String::new()),
            demo,
            meetings: RefCell::default(),
            fired: RefCell::default(),
            dismissed: RefCell::default(),
            alerts: RefCell::default(),
            agenda: RefCell::default(),
            refreshing: Cell::new(false),
            login_window: RefCell::default(),
            login_starting: Cell::new(false),
            login_needed: Cell::new(false),
            login_declined: Cell::new(false),
            error: RefCell::new(cfg_error),
            last_sync: Cell::new(None),
            tray: RefCell::default(),
            tray_state: RefCell::default(),
            _hold: app.hold(),
        });
        ui::set_teams_app(this.cfg.teams_app);

        // Icona a la barra superior
        let (tx, rx) = async_channel::unbounded::<TrayAction>();
        let tray = MeetingTray { state: TrayState::default(), tx };
        let spawn = runtime().spawn(async move { tray.assume_sni_available(true).spawn().await });
        {
            let this = this.clone();
            glib::spawn_future_local(async move {
                match spawn.await {
                    Ok(Ok(handle)) => {
                        *this.tray.borrow_mut() = Some(handle);
                        this.tray_state.borrow_mut().take();
                        this.tick();
                    }
                    Ok(Err(e)) => eprintln!("No s'ha pogut crear la icona de la barra: {e}"),
                    Err(e) => eprintln!("No s'ha pogut crear la icona de la barra: {e}"),
                }
            });
        }
        {
            let this = this.clone();
            glib::spawn_future_local(async move {
                while let Ok(action) = rx.recv().await {
                    this.handle_tray(action);
                }
            });
        }

        {
            let this = this.clone();
            glib::timeout_add_seconds_local(1, move || {
                this.tick();
                glib::ControlFlow::Continue
            });
        }

        if demo {
            this.load_demo();
        } else {
            if this.cfg.source == config::Source::Ics {
                *this.auth_desc.borrow_mut() = "Calendari publicat d'Outlook (ICS)".into();
                this.refresh();
            } else {
                this.init_auth(logout);
            }
            let this2 = this.clone();
            glib::timeout_add_seconds_local(this.cfg.poll_interval_secs, move || {
                this2.refresh();
                glib::ControlFlow::Continue
            });
        }
        this
    }

    fn init_auth(self: &Rc<Self>, logout: bool) {
        let (cfg, http, slot) = (self.cfg.clone(), self.http.clone(), self.auth.clone());
        let this = self.clone();
        glib::spawn_future_local(async move {
            let r = runtime()
                .spawn(async move {
                    let mut a = Auth::new(&cfg, http).await?;
                    if logout {
                        a.logout().await;
                    }
                    let desc = a.describe();
                    *slot.lock().await = Some(a);
                    anyhow::Ok(desc)
                })
                .await;
            match flatten(r) {
                Ok(desc) => {
                    *this.auth_desc.borrow_mut() = desc;
                    this.refresh();
                }
                Err(e) => this.set_error(Some(format!("{e:#}"))),
            }
        });
    }

    fn refresh(self: &Rc<Self>) {
        if self.demo || self.refreshing.replace(true) {
            return;
        }
        let (auth, http, hours) = (self.auth.clone(), self.http.clone(), self.cfg.lookahead_hours);
        let ics_url = (self.cfg.source == config::Source::Ics).then(|| self.cfg.ics_url.clone());
        let this = self.clone();
        glib::spawn_future_local(async move {
            let r = runtime()
                .spawn(async move {
                    match ics_url {
                        Some(url) => ics::fetch_meetings(&http, &url, hours)
                            .await
                            .map_err(AuthError::Other),
                        None => sync(auth, http, hours).await,
                    }
                })
                .await;
            this.refreshing.set(false);
            match r {
                Ok(Ok(meetings)) => this.set_meetings(meetings),
                Ok(Err(AuthError::LoginRequired)) => {
                    this.login_needed.set(true);
                    this.set_error(None);
                    if !this.login_declined.get() {
                        this.start_login();
                    }
                }
                Ok(Err(AuthError::Other(e))) => this.set_error(Some(format!("{e:#}"))),
                Err(e) => this.set_error(Some(e.to_string())),
            }
        });
    }

    fn start_login(self: &Rc<Self>) {
        if let Some(w) = self.login_window.borrow().as_ref() {
            w.window.present();
            return;
        }
        if self.login_starting.replace(true) {
            return;
        }
        let (auth, http) = (self.auth.clone(), self.http.clone());
        let this = self.clone();
        glib::spawn_future_local(async move {
            let (auth2, http2) = (auth.clone(), http.clone());
            let r = runtime()
                .spawn(async move {
                    let params = auth.lock().await.as_ref().and_then(Auth::device_params);
                    let (cid, tenant) = params.ok_or_else(|| {
                        anyhow!("Cal revisar el compte a Configuració → Comptes en línia")
                    })?;
                    let dc = auth::request_device_code(&http, &cid, &tenant).await?;
                    anyhow::Ok((cid, tenant, dc))
                })
                .await;
            let (cid, tenant, dc) = match flatten(r) {
                Ok(v) => v,
                Err(e) => {
                    this.login_starting.set(false);
                    this.set_error(Some(format!("{e:#}")));
                    return;
                }
            };

            let dc2 = dc.clone();
            let poll = runtime().spawn(async move {
                let tokens = auth::poll_device_code(&http2, &cid, &tenant, &dc2).await?;
                if let Some(a) = auth2.lock().await.as_mut() {
                    a.set_tokens(tokens).await;
                }
                anyhow::Ok(())
            });
            let abort = poll.abort_handle();
            let this2 = this.clone();
            let win = ui::LoginWindow::new(&this.app, &dc.user_code, &dc.verification_uri, move || {
                abort.abort();
                this2.login_declined.set(true);
                let _ = this2.login_window.borrow_mut().take();
            });
            *this.login_window.borrow_mut() = Some(win);
            this.login_starting.set(false);

            let res = poll.await;
            let win = this.login_window.borrow_mut().take();
            if let Some(w) = win {
                w.finish();
            }
            match res {
                Ok(Ok(())) => {
                    this.login_needed.set(false);
                    this.login_declined.set(false);
                    this.set_error(None);
                    this.refresh();
                }
                Ok(Err(e)) => this.set_error(Some(format!("Inici de sessió fallit: {e:#}"))),
                Err(_) => {} // cancel·lat per l'usuari
            }
        });
    }

    fn set_error(self: &Rc<Self>, e: Option<String>) {
        if let Some(msg) = &e {
            eprintln!("meeting-alert: {msg}");
        }
        *self.error.borrow_mut() = e;
        self.tick();
    }

    fn set_meetings(self: &Rc<Self>, meetings: Vec<Meeting>) {
        self.login_needed.set(false);
        *self.error.borrow_mut() = None;
        self.last_sync.set(Some(Utc::now()));
        let keys: HashSet<String> = meetings.iter().map(Meeting::key).collect();
        self.fired.borrow_mut().retain(|(k, _)| keys.contains(k));
        self.dismissed.borrow_mut().retain(|k| keys.contains(k));
        for (k, w) in self.alerts.borrow().iter() {
            if let Some(m) = meetings.iter().find(|m| m.key() == *k) {
                w.update_meeting(m);
            }
        }
        *self.meetings.borrow_mut() = meetings;
        self.tick();
    }

    fn eligible(&self, m: &Meeting) -> bool {
        !m.is_cancelled
            && !m.is_all_day
            && !(self.cfg.ignore_declined && m.response == "declined")
            && !(self.cfg.ignore_free && m.show_as == "free")
    }

    fn tick(self: &Rc<Self>) {
        let now = Utc::now();
        let max_secs = self.cfg.alerts[0] as i64 * 60;
        let mut to_show = Vec::new();
        let mut next: Option<Meeting> = None;
        {
            let meetings = self.meetings.borrow();
            let dismissed = self.dismissed.borrow();
            let mut fired = self.fired.borrow_mut();
            for m in meetings.iter().filter(|m| self.eligible(m)) {
                let secs = (m.start - now).num_seconds();
                if secs > max_secs || secs < -120 {
                    continue;
                }
                if next.is_none() {
                    next = Some(m.clone());
                }
                let key = m.key();
                if dismissed.contains(&key) {
                    continue;
                }
                // Llindars ja superats (ordenats de més gran a més petit).
                let crossed: Vec<u32> = self
                    .cfg
                    .alerts
                    .iter()
                    .copied()
                    .filter(|t| secs <= *t as i64 * 60)
                    .collect();
                let Some(&smallest) = crossed.last() else { continue };
                if !fired.contains(&(key.clone(), smallest)) {
                    for t in crossed {
                        fired.insert((key.clone(), t));
                    }
                    to_show.push(m.clone());
                }
            }
        }
        for m in &to_show {
            self.show_alert(m, true);
        }
        let windows: Vec<_> = self.alerts.borrow().values().cloned().collect();
        for w in windows {
            w.tick(now);
        }
        self.update_tray(next, now);
    }

    fn show_alert(self: &Rc<Self>, m: &Meeting, renew: bool) {
        let key = m.key();
        let existing = self.alerts.borrow().get(&key).cloned();
        if let Some(w) = existing {
            if !renew {
                w.present();
                return;
            }
            // Una finestra nova s'aixeca per sobre; present() d'una existent
            // pot quedar bloquejat per la prevenció de robatori de focus.
            self.alerts.borrow_mut().remove(&key);
            w.window.destroy();
        }
        let this = self.clone();
        let k = key.clone();
        let win = ui::AlertWindow::new(&self.app, m, move |action| {
            if matches!(action, ui::AlertAction::Dismiss | ui::AlertAction::Joined) {
                this.dismissed.borrow_mut().insert(k.clone());
            }
            this.alerts.borrow_mut().remove(&k);
            this.tick();
        });
        self.alerts.borrow_mut().insert(key, win.clone());
        win.present();
    }

    fn update_tray(&self, next: Option<Meeting>, now: DateTime<Utc>) {
        let mut st = TrayState {
            login_needed: self.login_needed.get(),
            error: self.error.borrow().clone(),
            ..Default::default()
        };
        let stale = self
            .last_sync
            .get()
            .is_none_or(|t| now - t > Duration::minutes(10));
        match next {
            Some(m) => {
                let secs = (m.start - now).num_seconds();
                st.label = if secs > 60 {
                    format!("{} min", ui::minutes_left(secs))
                } else if secs > 0 {
                    "< 1 min".into()
                } else {
                    "Ara".into()
                };
                let smallest = *self.cfg.alerts.last().unwrap() as i64 * 60;
                st.visible = true;
                st.urgent = secs <= smallest && !self.dismissed.borrow().contains(&m.key());
                st.title = format!("{} · {}", ui::countdown_text(secs), m.subject);
                st.body = ui::fmt_range(&m);
                if !m.location.is_empty() {
                    st.body.push('\n');
                    st.body.push_str(&m.location);
                }
                st.next = Some((m.key(), m.subject.clone(), m.join_url.clone()));
            }
            None => {
                st.visible = self.cfg.always_show_tray
                    || st.login_needed
                    || (st.error.is_some() && stale);
                st.title = "Meeting Alert".into();
                st.body = if st.login_needed {
                    "Cal iniciar la sessió a Microsoft 365".into()
                } else if let Some(e) = &st.error {
                    e.clone()
                } else {
                    format!("Cap reunió en els propers {} minuts", self.cfg.alerts[0])
                };
            }
        }
        if self.tray_state.borrow().as_ref() == Some(&st) {
            return;
        }
        *self.tray_state.borrow_mut() = Some(st.clone());
        if let Some(handle) = self.tray.borrow().clone() {
            runtime().spawn(async move {
                handle.update(move |t| t.state = st).await;
            });
        }
    }

    fn handle_tray(self: &Rc<Self>, action: TrayAction) {
        match action {
            TrayAction::Join(url) => {
                ui::open_join(&url);
                let key = self
                    .meetings
                    .borrow()
                    .iter()
                    .find(|m| m.join_url.as_deref() == Some(url.as_str()))
                    .map(Meeting::key);
                if let Some(k) = key {
                    self.dismissed.borrow_mut().insert(k.clone());
                    let w = self.alerts.borrow_mut().remove(&k);
                    if let Some(w) = w {
                        w.window.destroy();
                    }
                }
                self.tick();
            }
            TrayAction::ShowMeeting(key) => self.open_meeting(&key),
            TrayAction::ShowAgenda => self.show_agenda(),
            TrayAction::Refresh => self.refresh(),
            TrayAction::Login => {
                self.login_declined.set(false);
                self.start_login();
            }
            TrayAction::Quit => self.app.quit(),
        }
    }

    fn open_meeting(self: &Rc<Self>, key: &str) {
        let m = self.meetings.borrow().iter().find(|m| m.key() == key).cloned();
        if let Some(m) = m {
            self.show_alert(&m, false);
        }
    }

    fn show_agenda(self: &Rc<Self>) {
        if let Some(old) = self.agenda.borrow_mut().take() {
            old.destroy();
        }
        let mut status = match self.last_sync.get() {
            Some(t) => format!("Sincronitzat a les {}", ui::fmt_time(t)),
            None if self.demo => "Mode demostració".into(),
            None => "Encara no s'ha sincronitzat".into(),
        };
        let desc = self.auth_desc.borrow();
        if !desc.is_empty() {
            status.push_str(" · ");
            status.push_str(&desc);
        }
        if self.login_needed.get() {
            status.push_str("\nCal iniciar la sessió (menú de la icona de la barra superior).");
        }
        if let Some(e) = self.error.borrow().as_ref() {
            status.push_str("\nError: ");
            status.push_str(e);
        }
        let this = self.clone();
        let meetings = self.meetings.borrow().clone();
        let win = ui::show_agenda(&self.app, &meetings, &status, move |key| this.open_meeting(&key));
        *self.agenda.borrow_mut() = Some(win);
    }

    fn load_demo(self: &Rc<Self>) {
        let now = Utc::now();
        let mk = |id: &str, subject: &str, start_min: i64, len: i64| Meeting {
            id: id.into(),
            subject: subject.into(),
            start: now + Duration::seconds(start_min * 60 + 30),
            end: now + Duration::minutes(start_min + len),
            location: "Reunió de Microsoft Teams".into(),
            organizer: "Anna Puig".into(),
            attendees: vec![
                "Joan Serra".into(),
                "Marta Vidal".into(),
                "Pau Ferrer".into(),
                "Laia Roca".into(),
            ],
            preview: "Hola a tothom, repassarem l'estat del projecte, els bloquejos de la \
                      setmana i la planificació del proper sprint. Porteu les vostres \
                      actualitzacions preparades."
                .into(),
            join_url: Some("https://teams.microsoft.com/l/meetup-join/demo".into()),
            web_link: Some("https://outlook.office.com/calendar/".into()),
            response: "accepted".into(),
            show_as: "busy".into(),
            is_cancelled: false,
            is_all_day: false,
        };
        *self.auth_desc.borrow_mut() = "Dades de prova".into();
        self.set_meetings(vec![
            mk("demo-1", "Revisió setmanal del projecte", 10, 45),
            mk("demo-2", "1:1 amb l'equip de producte", 120, 30),
        ]);
    }
}

/// `--list`: descarrega el calendari i mostra les properes reunions per terminal.
fn list_meetings() -> glib::ExitCode {
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e:#}");
            return glib::ExitCode::FAILURE;
        }
    };
    if cfg.source == config::Source::Graph && cfg.client_id.trim().is_empty() {
        println!(
            "Encara no hi ha cap calendari configurat.\n\
             Edita {} i posa l'enllaç ICS d'Outlook a ics_url = \"…\" (vegeu INSTALL.md).",
            config::config_dir().join("config.toml").display()
        );
        return glib::ExitCode::FAILURE;
    }
    let http = reqwest::Client::new();
    let hours = cfg.lookahead_hours;
    let result = runtime().block_on(async {
        match cfg.source {
            config::Source::Ics => ics::fetch_meetings(&http, &cfg.ics_url, hours).await,
            _ => {
                let auth = Arc::new(Mutex::new(Some(Auth::new(&cfg, http.clone()).await?)));
                sync(auth, http, hours).await.map_err(|e| anyhow!("{e}"))
            }
        }
    });
    match result {
        Ok(meetings) => {
            println!("{} reunions en les properes {hours} h:", meetings.len());
            for m in &meetings {
                let mut flags = Vec::new();
                if m.join_url.is_some() {
                    flags.push("Teams");
                }
                if m.is_cancelled {
                    flags.push("cancel·lada");
                }
                if m.is_all_day {
                    flags.push("dia sencer");
                }
                if !m.show_as.is_empty() {
                    flags.push(&m.show_as);
                }
                println!("  {}  {}  [{}]", ui::fmt_range(m), m.subject, flags.join(", "));
            }
            glib::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Error: {e:#}");
            glib::ExitCode::FAILURE
        }
    }
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "meeting-alert – avisos de reunions d'Outlook 365 / Teams\n\n\
             Opcions:\n  --demo     Mostra reunions de prova (sense connectar a Microsoft)\n  \
             --list     Mostra les properes reunions al terminal i surt\n  \
             --logout   Esborra la sessió desada al clauer i torna a demanar l'inici de sessió\n\n\
             Configuració: {}",
            config::config_dir().join("config.toml").display()
        );
        return glib::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--list") {
        return list_meetings();
    }
    let demo = args.iter().any(|a| a == "--demo");
    let logout = args.iter().any(|a| a == "--logout");

    let app = adw::Application::builder().application_id(APP_ID).build();
    let state: Rc<RefCell<Option<Rc<App>>>> = Rc::default();
    app.connect_activate(move |app| {
        // Segona execució mentre ja corre: mostra l'agenda.
        if let Some(s) = state.borrow().as_ref() {
            s.show_agenda();
            return;
        }
        *state.borrow_mut() = Some(App::start(app, demo, logout));
    });
    // No passem els nostres arguments a GTK.
    app.run_with_args(&args[..1])
}
