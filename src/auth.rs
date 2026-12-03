//! Obtenció de tokens d'accés per a Microsoft Graph.
//!
//! Dos mecanismes:
//! * GNOME Online Accounts (compte "Microsoft 365", proveïdor `ms_graph`) via D-Bus.
//! * OAuth 2.0 device code flow, amb el refresh token desat al clauer de GNOME (oo7).

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::time::{Duration, Instant};

use crate::config::{AuthMode, Config};

const SCOPES: &str = "offline_access User.Read Calendars.Read";
const GOA_BUS: &str = "org.gnome.OnlineAccounts";

#[derive(Debug)]
pub enum AuthError {
    LoginRequired,
    Other(anyhow::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::LoginRequired => write!(f, "Cal iniciar la sessió"),
            AuthError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for AuthError {
    fn from(e: anyhow::Error) -> Self {
        AuthError::Other(e)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Tokens {
    access: String,
    refresh: Option<String>,
    expires_in: u64,
}

impl TokenResponse {
    fn into_tokens(self) -> Result<Tokens, (String, String)> {
        match self.access_token {
            Some(access) => Ok(Tokens {
                access,
                refresh: self.refresh_token,
                expires_in: self.expires_in.unwrap_or(3600),
            }),
            None => Err((
                self.error.unwrap_or_else(|| "unknown_error".into()),
                self.error_description.unwrap_or_default(),
            )),
        }
    }
}

struct GoaAccount {
    conn: zbus::Connection,
    path: zbus::zvariant::OwnedObjectPath,
    identity: String,
}

struct DeviceAuth {
    client_id: String,
    tenant: String,
    access: Option<(String, Instant)>,
    refresh: Option<String>,
    loaded: bool,
}

enum Backend {
    Goa(GoaAccount),
    Device(DeviceAuth),
}

pub struct Auth {
    backend: Backend,
    http: reqwest::Client,
}

impl Auth {
    pub async fn new(cfg: &Config, http: reqwest::Client) -> Result<Self> {
        let device = || -> Result<Backend> {
            if cfg.client_id.trim().is_empty() {
                bail!(
                    "No hi ha cap compte Microsoft 365 a «Comptes en línia» de GNOME i \
                     no s'ha configurat cap client_id a ~/.config/meeting-alert/config.toml"
                );
            }
            Ok(Backend::Device(DeviceAuth {
                client_id: cfg.client_id.trim().to_string(),
                tenant: cfg.tenant.trim().to_string(),
                access: None,
                refresh: None,
                loaded: false,
            }))
        };
        let backend = match cfg.auth {
            AuthMode::DeviceCode => device()?,
            AuthMode::Goa => Backend::Goa(find_goa().await?.ok_or_else(|| {
                anyhow!("No s'ha trobat cap compte Microsoft 365 a «Comptes en línia» de GNOME")
            })?),
            AuthMode::Auto => match find_goa().await {
                Ok(Some(acc)) => Backend::Goa(acc),
                Ok(None) => device()?,
                Err(e) => {
                    eprintln!("GNOME Online Accounts no disponible: {e:#}");
                    device()?
                }
            },
        };
        Ok(Self { backend, http })
    }

    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::Goa(a) => format!("Comptes en línia de GNOME ({})", a.identity),
            Backend::Device(_) => "Inici de sessió de Microsoft".into(),
        }
    }

    /// Paràmetres per fer el device-code flow sense tenir l'objecte bloquejat.
    pub fn device_params(&self) -> Option<(String, String)> {
        match &self.backend {
            Backend::Device(d) => Some((d.client_id.clone(), d.tenant.clone())),
            Backend::Goa(_) => None,
        }
    }

    pub fn invalidate(&mut self) {
        if let Backend::Device(d) = &mut self.backend {
            d.access = None;
        }
    }

    pub async fn token(&mut self) -> Result<String, AuthError> {
        match &mut self.backend {
            Backend::Goa(acc) => goa_token(acc).await.map_err(AuthError::Other),
            Backend::Device(d) => {
                if let Some((tok, exp)) = &d.access
                    && *exp > Instant::now() + Duration::from_secs(60)
                {
                    return Ok(tok.clone());
                }
                if !d.loaded {
                    d.loaded = true;
                    match keyring_load(&d.client_id, &d.tenant).await {
                        Ok(rt) => d.refresh = rt,
                        Err(e) => eprintln!("No s'ha pogut llegir el clauer: {e:#}"),
                    }
                }
                let Some(rt) = d.refresh.clone() else {
                    return Err(AuthError::LoginRequired);
                };
                let resp: TokenResponse = self
                    .http
                    .post(token_url(&d.tenant))
                    .form(&[
                        ("client_id", d.client_id.as_str()),
                        ("grant_type", "refresh_token"),
                        ("refresh_token", rt.as_str()),
                        ("scope", SCOPES),
                    ])
                    .send()
                    .await
                    .context("No s'ha pogut contactar amb login.microsoftonline.com")?
                    .json()
                    .await
                    .context("Resposta de token invàlida")?;
                match resp.into_tokens() {
                    Ok(t) => {
                        let access = t.access.clone();
                        Self::store(d, t).await;
                        Ok(access)
                    }
                    Err((err, desc)) => {
                        eprintln!("Refresh token rebutjat: {err}: {desc}");
                        d.refresh = None;
                        let _ = keyring_delete(&d.client_id, &d.tenant).await;
                        Err(AuthError::LoginRequired)
                    }
                }
            }
        }
    }

    pub async fn set_tokens(&mut self, t: Tokens) {
        if let Backend::Device(d) = &mut self.backend {
            Self::store(d, t).await;
        }
    }

    async fn store(d: &mut DeviceAuth, t: Tokens) {
        d.access = Some((t.access, Instant::now() + Duration::from_secs(t.expires_in)));
        if let Some(rt) = t.refresh
            && d.refresh.as_deref() != Some(rt.as_str())
        {
            if let Err(e) = keyring_store(&d.client_id, &d.tenant, &rt).await {
                eprintln!("No s'ha pogut desar el token al clauer: {e:#}");
            }
            d.refresh = Some(rt);
        }
    }

    pub async fn logout(&mut self) {
        if let Backend::Device(d) = &mut self.backend {
            d.access = None;
            d.refresh = None;
            let _ = keyring_delete(&d.client_id, &d.tenant).await;
        }
    }
}

fn token_url(tenant: &str) -> String {
    format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token")
}

pub async fn request_device_code(
    http: &reqwest::Client,
    client_id: &str,
    tenant: &str,
) -> Result<DeviceCode> {
    let resp = http
        .post(format!(
            "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode"
        ))
        .form(&[("client_id", client_id), ("scope", SCOPES)])
        .send()
        .await
        .context("No s'ha pogut contactar amb login.microsoftonline.com")?;
    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("Microsoft ha rebutjat la petició de codi: {body}");
    }
    Ok(resp.json().await?)
}

pub async fn poll_device_code(
    http: &reqwest::Client,
    client_id: &str,
    tenant: &str,
    dc: &DeviceCode,
) -> Result<Tokens> {
    let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
    let mut interval = dc.interval.max(1);
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if Instant::now() > deadline {
            bail!("El codi ha caducat");
        }
        let resp: TokenResponse = http
            .post(token_url(tenant))
            .form(&[
                ("client_id", client_id),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", dc.device_code.as_str()),
            ])
            .send()
            .await?
            .json()
            .await?;
        match resp.into_tokens() {
            Ok(t) => return Ok(t),
            Err((e, _)) if e == "authorization_pending" => {}
            Err((e, _)) if e == "slow_down" => interval += 5,
            Err((e, desc)) => bail!("{e}: {desc}"),
        }
    }
}

// ---------- GNOME Online Accounts ----------

async fn find_goa() -> Result<Option<GoaAccount>> {
    let conn = zbus::Connection::session().await?;
    let om = zbus::fdo::ObjectManagerProxy::builder(&conn)
        .destination(GOA_BUS)?
        .path("/org/gnome/OnlineAccounts")?
        .build()
        .await?;
    let objects = om.get_managed_objects().await?;
    for (path, ifaces) in objects {
        let mut account = None;
        let mut has_oauth2 = false;
        for (name, props) in &ifaces {
            match name.as_str() {
                "org.gnome.OnlineAccounts.Account" => account = Some(props),
                "org.gnome.OnlineAccounts.OAuth2Based" => has_oauth2 = true,
                _ => {}
            }
        }
        let Some(props) = account else { continue };
        let get_str = |k: &str| {
            props
                .get(k)
                .and_then(|v| <&str>::try_from(&**v).ok())
                .unwrap_or_default()
                .to_string()
        };
        let calendar_disabled = props
            .get("CalendarDisabled")
            .and_then(|v| bool::try_from(&**v).ok())
            .unwrap_or(false);
        if get_str("ProviderType") == "ms_graph" && has_oauth2 && !calendar_disabled {
            return Ok(Some(GoaAccount {
                conn: conn.clone(),
                path,
                identity: get_str("PresentationIdentity"),
            }));
        }
    }
    Ok(None)
}

async fn goa_token(acc: &GoaAccount) -> Result<String> {
    let proxy = zbus::Proxy::new(
        &acc.conn,
        GOA_BUS,
        acc.path.as_ref(),
        "org.gnome.OnlineAccounts.OAuth2Based",
    )
    .await?;
    let (token, _expires): (String, i32) = proxy.call("GetAccessToken", &()).await.context(
        "GNOME Online Accounts no ha pogut donar un token; revisa el compte a Configuració → Comptes en línia",
    )?;
    Ok(token)
}

// ---------- Clauer (Secret Service) ----------

fn attrs<'a>(client_id: &'a str, tenant: &'a str) -> [(&'static str, &'a str); 3] {
    [
        ("application", "meeting-alert"),
        ("client_id", client_id),
        ("tenant", tenant),
    ]
}

async fn keyring_load(client_id: &str, tenant: &str) -> Result<Option<String>> {
    let kr = oo7::Keyring::new().await?;
    let _ = kr.unlock().await;
    let items = kr.search_items(&attrs(client_id, tenant)).await?;
    match items.first() {
        Some(item) => {
            let _ = item.unlock().await;
            let secret = item.secret().await?;
            Ok(Some(String::from_utf8(secret.to_vec())?))
        }
        None => Ok(None),
    }
}

async fn keyring_store(client_id: &str, tenant: &str, refresh: &str) -> Result<()> {
    let kr = oo7::Keyring::new().await?;
    let _ = kr.unlock().await;
    kr.create_item(
        "Meeting Alert – Microsoft 365",
        &attrs(client_id, tenant),
        refresh,
        true,
    )
    .await?;
    Ok(())
}

async fn keyring_delete(client_id: &str, tenant: &str) -> Result<()> {
    let kr = oo7::Keyring::new().await?;
    kr.delete(&attrs(client_id, tenant)).await?;
    Ok(())
}
