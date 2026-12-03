//! Lectura del calendari d'Outlook 365 via Microsoft Graph (`/me/calendarView`).

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub struct Meeting {
    pub id: String,
    pub subject: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub location: String,
    pub organizer: String,
    pub attendees: Vec<String>,
    pub preview: String,
    pub join_url: Option<String>,
    pub web_link: Option<String>,
    pub response: String,
    pub show_as: String,
    pub is_cancelled: bool,
    pub is_all_day: bool,
}

impl Meeting {
    /// Clau única: si la reunió es reprograma, es torna a avisar.
    pub fn key(&self) -> String {
        format!("{}@{}", self.id, self.start.timestamp())
    }
}

pub enum FetchError {
    Unauthorized,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for FetchError {
    fn from(e: anyhow::Error) -> Self {
        FetchError::Other(e)
    }
}

impl From<reqwest::Error> for FetchError {
    fn from(e: reqwest::Error) -> Self {
        FetchError::Other(e.into())
    }
}

#[derive(Deserialize)]
struct Page {
    value: Vec<Event>,
    #[serde(rename = "@odata.nextLink")]
    next_link: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    id: String,
    subject: Option<String>,
    start: GraphDateTime,
    end: GraphDateTime,
    location: Option<Location>,
    organizer: Option<Recipient>,
    attendees: Option<Vec<Recipient>>,
    body_preview: Option<String>,
    online_meeting: Option<OnlineMeeting>,
    online_meeting_url: Option<String>,
    web_link: Option<String>,
    is_cancelled: Option<bool>,
    is_all_day: Option<bool>,
    show_as: Option<String>,
    response_status: Option<ResponseStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphDateTime {
    date_time: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipient {
    email_address: Option<EmailAddress>,
}

#[derive(Deserialize)]
struct EmailAddress {
    name: Option<String>,
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnlineMeeting {
    join_url: Option<String>,
}

#[derive(Deserialize)]
struct ResponseStatus {
    response: Option<String>,
}

impl Recipient {
    fn display(&self) -> Option<String> {
        let e = self.email_address.as_ref()?;
        e.name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| e.address.clone())
    }
}

fn parse_utc(s: &str) -> Result<DateTime<Utc>> {
    Ok(NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .with_context(|| format!("Data invàlida: {s}"))?
        .and_utc())
}

/// Busca un enllaç de videoconferència dins d'un text (ubicació, cos...).
pub fn find_meeting_url(text: &str) -> Option<String> {
    const HOSTS: [&str; 4] = [
        "teams.microsoft.com",
        "teams.live.com",
        "zoom.us/",
        "meet.google.com",
    ];
    text.split(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"')
        .filter(|w| w.starts_with("https://"))
        .find(|w| HOSTS.iter().any(|h| w.contains(h)))
        .map(|w| w.trim_end_matches([')', ']', '.', ',']).to_string())
}

impl TryFrom<Event> for Meeting {
    type Error = anyhow::Error;

    fn try_from(e: Event) -> Result<Self> {
        let location = e
            .location
            .and_then(|l| l.display_name)
            .unwrap_or_default();
        let preview = e.body_preview.unwrap_or_default().trim().to_string();
        let join_url = e
            .online_meeting
            .and_then(|o| o.join_url)
            .or(e.online_meeting_url)
            .filter(|u| !u.is_empty())
            .or_else(|| find_meeting_url(&location))
            .or_else(|| find_meeting_url(&preview));
        let organizer = e.organizer.as_ref().and_then(Recipient::display).unwrap_or_default();
        let attendees = e
            .attendees
            .unwrap_or_default()
            .iter()
            .filter_map(Recipient::display)
            .filter(|n| *n != organizer)
            .collect();
        Ok(Meeting {
            subject: e
                .subject
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "(Sense títol)".into()),
            start: parse_utc(&e.start.date_time)?,
            end: parse_utc(&e.end.date_time)?,
            id: e.id,
            location,
            organizer,
            attendees,
            preview,
            join_url,
            web_link: e.web_link,
            response: e
                .response_status
                .and_then(|r| r.response)
                .unwrap_or_default(),
            show_as: e.show_as.unwrap_or_default(),
            is_cancelled: e.is_cancelled.unwrap_or(false),
            is_all_day: e.is_all_day.unwrap_or(false),
        })
    }
}

pub async fn fetch_meetings(
    http: &reqwest::Client,
    token: &str,
    lookahead_hours: i64,
) -> Result<Vec<Meeting>, FetchError> {
    let now = Utc::now();
    let from = (now - chrono::Duration::hours(2)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let to = (now + chrono::Duration::hours(lookahead_hours.max(1)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let mut url = reqwest::Url::parse_with_params(
        "https://graph.microsoft.com/v1.0/me/calendarView",
        &[
            ("startDateTime", from.as_str()),
            ("endDateTime", to.as_str()),
            (
                "$select",
                "id,subject,start,end,location,organizer,attendees,bodyPreview,onlineMeeting,\
                 onlineMeetingUrl,webLink,isCancelled,isAllDay,showAs,responseStatus",
            ),
            ("$orderby", "start/dateTime"),
            ("$top", "100"),
        ],
    )
    .context("URL invàlida")?;

    let mut meetings = Vec::new();
    for _ in 0..10 {
        let resp = http
            .get(url.clone())
            .bearer_auth(token)
            .header("Prefer", "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"")
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(FetchError::Unauthorized);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(FetchError::Other(anyhow::anyhow!("Graph ha retornat {status}: {body}")));
        }
        let page: Page = resp.json().await?;
        for ev in page.value {
            match Meeting::try_from(ev) {
                Ok(m) => meetings.push(m),
                Err(e) => eprintln!("S'ignora un esdeveniment: {e:#}"),
            }
        }
        match page.next_link {
            Some(next) => url = reqwest::Url::parse(&next).context("nextLink invàlid")?,
            None => break,
        }
    }
    meetings.sort_by_key(|m| m.start);
    Ok(meetings)
}
