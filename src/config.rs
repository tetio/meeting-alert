use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    /// GNOME Online Accounts si hi ha un compte Microsoft 365, si no device-code.
    Auto,
    /// Només GNOME Online Accounts (Configuració → Comptes en línia → Microsoft 365).
    Goa,
    /// OAuth "device code" contra Microsoft Entra ID amb el `client_id` configurat.
    DeviceCode,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// "ics" si hi ha `ics_url`, si no "graph".
    Auto,
    /// Microsoft Graph (requereix autenticació).
    Graph,
    /// Calendari publicat d'Outlook (URL .ics), sense autenticació.
    Ics,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub source: Source,
    pub ics_url: String,
    pub auth: AuthMode,
    pub client_id: String,
    pub tenant: String,
    /// Minuts abans de la reunió en què es mostra l'avís.
    pub alerts: Vec<u32>,
    pub poll_interval_secs: u32,
    pub lookahead_hours: i64,
    pub always_show_tray: bool,
    pub ignore_declined: bool,
    pub ignore_free: bool,
    /// Obre les reunions de Teams a l'app (teams-for-linux) en lloc del navegador.
    pub teams_app: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source: Source::Auto,
            ics_url: String::new(),
            auth: AuthMode::Auto,
            client_id: String::new(),
            tenant: "organizations".into(),
            alerts: vec![15, 10, 5],
            poll_interval_secs: 180,
            lookahead_hours: 24,
            always_show_tray: false,
            ignore_declined: true,
            ignore_free: false,
            teams_app: true,
        }
    }
}

const TEMPLATE: &str = r#"# Configuració de Meeting Alert

# D'on es llegeix el calendari:
#   "auto"  → "ics" si hi ha ics_url, si no "graph"
#   "ics"   → calendari publicat d'Outlook (no cal cap permís d'administrador)
#   "graph" → Microsoft Graph (vegeu "auth" més avall)
source = "auto"

# Enllaç ICS del calendari publicat. A Outlook web:
#   Configuració → Calendari → Calendaris compartits → Publica un calendari
#   → Calendari, «Pot veure tots els detalls» → Publica → copia l'enllaç ICS.
# Aquest enllaç és secret: qui el tingui pot veure el teu calendari.
ics_url = ""

# Com s'obté el calendari:
#   "auto"        → GNOME Online Accounts (Microsoft 365) si n'hi ha; si no, "device-code"
#   "goa"         → només GNOME Online Accounts
#   "device-code" → inici de sessió propi amb el codi de dispositiu de Microsoft
auth = "auto"

# Necessari per a "device-code": l'Application (client) ID d'una app registrada
# a Microsoft Entra ID (client públic, permisos delegats Calendars.Read i User.Read).
client_id = ""
tenant = "organizations"

# Minuts d'antelació dels avisos
alerts = [15, 10, 5]

# Cada quants segons es consulta el calendari
poll_interval_secs = 180
lookahead_hours = 24

# Mostra la icona a la barra superior encara que no hi hagi cap reunió propera
always_show_tray = false

# Ignora les reunions rebutjades / marcades com a "lliure"
ignore_declined = true
ignore_free = false

# Obre les reunions de Teams a l'aplicació instal·lada (teams-for-linux)
# en lloc del navegador
teams_app = true
"#;

pub fn config_dir() -> PathBuf {
    gtk::glib::user_config_dir().join("meeting-alert")
}

pub fn load() -> Result<Config> {
    let path = config_dir().join("config.toml");
    if !path.exists() {
        std::fs::create_dir_all(config_dir())?;
        std::fs::write(&path, TEMPLATE)?;
    }
    {
        // Pot contenir l'enllaç secret del calendari.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    let text = std::fs::read_to_string(&path)?;
    let mut cfg: Config =
        toml::from_str(&text).with_context(|| format!("Error llegint {}", path.display()))?;
    cfg.alerts.retain(|m| *m > 0);
    cfg.alerts.sort_unstable_by(|a, b| b.cmp(a));
    cfg.alerts.dedup();
    if cfg.alerts.is_empty() {
        cfg.alerts = Config::default().alerts;
    }
    cfg.poll_interval_secs = cfg.poll_interval_secs.max(30);
    if cfg.source == Source::Auto {
        cfg.source = if cfg.ics_url.trim().is_empty() { Source::Graph } else { Source::Ics };
    }
    Ok(cfg)
}
