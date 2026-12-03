//! Icona a la barra superior de GNOME (StatusNotifierItem, mostrada per
//! l'extensió «Ubuntu AppIndicators» que Ubuntu porta activada per defecte).

use ksni::menu::StandardItem;
use ksni::{MenuItem, Status, ToolTip};

#[derive(Debug, Clone)]
pub enum TrayAction {
    Join(String),
    ShowMeeting(String),
    ShowAgenda,
    Refresh,
    Login,
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrayState {
    pub visible: bool,
    pub urgent: bool,
    pub label: String,
    pub title: String,
    pub body: String,
    /// (clau, títol, enllaç per unir-se)
    pub next: Option<(String, String, Option<String>)>,
    pub login_needed: bool,
    pub error: Option<String>,
}

pub struct MeetingTray {
    pub state: TrayState,
    pub tx: async_channel::Sender<TrayAction>,
}

impl MeetingTray {
    fn send(&self, a: TrayAction) {
        let _ = self.tx.send_blocking(a);
    }

    fn item(label: &str, icon: &str, action: TrayAction) -> MenuItem<Self> {
        StandardItem {
            label: label.into(),
            icon_name: icon.into(),
            activate: Box::new(move |t: &mut Self| t.send(action.clone())),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for MeetingTray {
    fn id(&self) -> String {
        "meeting-alert".into()
    }

    fn title(&self) -> String {
        "Meeting Alert".into()
    }

    fn status(&self) -> Status {
        if !self.state.visible {
            Status::Passive
        } else if self.state.urgent {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn icon_name(&self) -> String {
        if self.state.login_needed || self.state.error.is_some() {
            "appointment-missed-symbolic".into()
        } else if self.state.next.is_some() {
            "appointment-soon-symbolic".into()
        } else {
            "x-office-calendar-symbolic".into()
        }
    }

    fn attention_icon_name(&self) -> String {
        "alarm-symbolic".into()
    }

    fn x_ayatana_label(&self) -> String {
        self.state.label.clone()
    }

    fn x_ayatana_label_guide(&self) -> String {
        "00 min".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: self.icon_name(),
            title: self.state.title.clone(),
            description: self.state.body.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        match &self.state.next {
            Some((key, _, _)) => self.send(TrayAction::ShowMeeting(key.clone())),
            None => self.send(TrayAction::ShowAgenda),
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = Vec::new();
        if let Some((key, subject, join)) = &self.state.next {
            items.push(Self::item(
                &format!("{} · {}", self.state.label, subject),
                "appointment-soon-symbolic",
                TrayAction::ShowMeeting(key.clone()),
            ));
            if let Some(url) = join {
                items.push(Self::item(
                    "Uneix-te a la reunió",
                    "camera-video-symbolic",
                    TrayAction::Join(url.clone()),
                ));
            }
            items.push(MenuItem::Separator);
        }
        if self.state.login_needed {
            items.push(Self::item(
                "Inicia la sessió a Microsoft 365…",
                "dialog-password-symbolic",
                TrayAction::Login,
            ));
        }
        if let Some(err) = &self.state.error {
            let mut short: String = err.chars().take(80).collect();
            if err.chars().count() > 80 {
                short.push('…');
            }
            items.push(
                StandardItem {
                    label: format!("Error: {short}"),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(Self::item(
            "Properes reunions",
            "x-office-calendar-symbolic",
            TrayAction::ShowAgenda,
        ));
        items.push(Self::item(
            "Actualitza ara",
            "view-refresh-symbolic",
            TrayAction::Refresh,
        ));
        items.push(MenuItem::Separator);
        items.push(Self::item("Surt", "application-exit-symbolic", TrayAction::Quit));
        items
    }
}
