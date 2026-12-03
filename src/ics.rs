//! Lectura d'un calendari publicat d'Outlook (URL .ics).
//!
//! Outlook web → Configuració → Calendari → Calendaris compartits → Publica un calendari
//! ("Pot veure tots els detalls") → enllaç ICS. No cal registrar cap aplicació.
//!
//! Inclou un analitzador iCalendar mínim, expansió de recurrències (RRULE/EXDATE/
//! RECURRENCE-ID) i traducció dels noms de zona horària de Windows que fa servir Outlook.

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rrule::{RRule, Tz, Unvalidated};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use crate::graph::{Meeting, find_meeting_url};

pub async fn fetch_meetings(
    http: &reqwest::Client,
    url: &str,
    lookahead_hours: i64,
) -> Result<Vec<Meeting>> {
    let url = match url.trim().strip_prefix("webcal://") {
        Some(rest) => format!("https://{rest}"),
        None => url.trim().to_string(),
    };
    let resp = http
        .get(&url)
        .send()
        .await
        .context("No s'ha pogut descarregar el calendari publicat")?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("El servidor del calendari ha retornat {status}");
    }
    let text = resp.text().await?;
    if !text.contains("BEGIN:VCALENDAR") {
        anyhow::bail!("La URL no retorna un calendari iCalendar (.ics)");
    }
    let now = Utc::now();
    parse_calendar(&text, now - Duration::hours(2), now + Duration::hours(lookahead_hours.max(1)))
}

// ---------- Analitzador iCalendar ----------

#[derive(Debug, Clone)]
struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Default)]
struct VEvent {
    props: Vec<Prop>,
}

impl VEvent {
    fn get(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Prop> + 'a {
        self.props.iter().filter(move |p| p.name == name)
    }
    fn text(&self, name: &str) -> String {
        self.get(name).map(|p| unescape(&p.value)).unwrap_or_default()
    }
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = raw.strip_prefix([' ', '\t']) {
            if let Some(last) = lines.last_mut() {
                last.push_str(cont);
                continue;
            }
        }
        if !raw.is_empty() {
            lines.push(raw.to_string());
        }
    }
    lines
}

fn parse_line(line: &str) -> Option<Prop> {
    // Separa "NOM;PARAM=..;PARAM=\"a:b\":valor" respectant les cometes.
    let mut in_quotes = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = Vec::new();
    let mut cur = String::new();
    in_quotes = false;
    for c in head.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    let mut it = parts.into_iter();
    let name = it.next()?.to_ascii_uppercase();
    let params = it
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((k.to_ascii_uppercase(), v.to_string()))
        })
        .collect();
    Some(Prop { name, params, value: value.to_string() })
}

fn parse_events(text: &str) -> Vec<VEvent> {
    let mut events = Vec::new();
    let mut current: Option<VEvent> = None;
    let mut nested = 0usize; // VALARM i altres subcomponents dins d'un VEVENT
    for line in unfold(text) {
        let Some(p) = parse_line(&line) else { continue };
        match (p.name.as_str(), p.value.to_ascii_uppercase().as_str()) {
            ("BEGIN", "VEVENT") if current.is_none() => current = Some(VEvent::default()),
            ("END", "VEVENT") if nested == 0 => events.extend(current.take()),
            ("BEGIN", _) if current.is_some() => nested += 1,
            ("END", _) if current.is_some() && nested > 0 => nested -= 1,
            _ => {
                if let Some(ev) = current.as_mut()
                    && nested == 0
                {
                    ev.props.push(p);
                }
            }
        }
    }
    events
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---------- Dates i zones horàries ----------

/// Zones de Windows (les que fa servir Outlook) → IANA.
const WINDOWS_TZ: &[(&str, &str)] = &[
    ("Romance Standard Time", "Europe/Madrid"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("Eastern Standard Time", "America/New_York"),
    ("Central Standard Time", "America/Chicago"),
    ("Mountain Standard Time", "America/Denver"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("Argentina Standard Time", "America/Buenos_Aires"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("UTC", "UTC"),
    ("Coordinated Universal Time", "UTC"),
];

fn resolve_tz(tzid: Option<&str>) -> Tz {
    let Some(name) = tzid.map(|t| t.trim_matches('"').trim()) else {
        return Tz::LOCAL;
    };
    if let Ok(tz) = chrono_tz::Tz::from_str(name) {
        return Tz::Tz(tz);
    }
    WINDOWS_TZ
        .iter()
        .find(|(w, _)| w.eq_ignore_ascii_case(name))
        .and_then(|(_, iana)| chrono_tz::Tz::from_str(iana).ok())
        .map(Tz::Tz)
        .unwrap_or(Tz::LOCAL)
}

/// Interpreta un valor DATE o DATE-TIME. Retorna (instant, és_dia_sencer).
fn parse_value(value: &str, tzid: Option<&str>, date_only: bool) -> Option<(DateTime<Tz>, bool)> {
    let v = value.trim();
    if date_only || v.len() == 8 {
        let d = NaiveDate::parse_from_str(v, "%Y%m%d").ok()?;
        let dt = Tz::LOCAL.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()?;
        return Some((dt, true));
    }
    if let Some(utc) = v.strip_suffix('Z') {
        let n = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?;
        return Some((n.and_utc().with_timezone(&Tz::UTC), false));
    }
    let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    let tz = resolve_tz(tzid);
    Some((tz.from_local_datetime(&n).earliest()?, false))
}

fn parse_dt(p: &Prop) -> Option<(DateTime<Tz>, bool)> {
    let date_only = p.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
    parse_value(&p.value, p.param("TZID"), date_only)
}

/// Tots els valors (separats per comes) d'EXDATE/RDATE en UTC.
fn parse_dt_list<'a>(props: impl Iterator<Item = &'a Prop>) -> Vec<DateTime<Utc>> {
    props
        .flat_map(|p| {
            let date_only = p.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
            p.value
                .split(',')
                .filter_map(move |v| parse_value(v, p.param("TZID"), date_only))
                .map(|(d, _)| d.with_timezone(&Utc))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn parse_duration(s: &str) -> Option<Duration> {
    // P[n]W | P[n]DT[n]H[n]M[n]S
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let s = s.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut num = String::new();
    for c in s.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' => {}
            'W' | 'D' | 'H' | 'M' | 'S' => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match c {
                    'W' => Duration::weeks(n),
                    'D' => Duration::days(n),
                    'H' => Duration::hours(n),
                    'M' => Duration::minutes(n),
                    _ => Duration::seconds(n),
                };
            }
            _ => return None,
        }
    }
    Some(if neg { -total } else { total })
}

/// L'UNTIL ha d'estar en UTC quan DTSTART té zona; Outlook no sempre ho compleix.
fn normalize_rrule(rule: &str, tz: Tz) -> String {
    rule.split(';')
        .map(|part| match part.split_once('=') {
            Some((k, v)) if k.eq_ignore_ascii_case("UNTIL") && !v.ends_with('Z') => {
                let naive = if v.len() == 8 {
                    NaiveDate::parse_from_str(v, "%Y%m%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(23, 59, 59))
                } else {
                    NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()
                };
                match naive.and_then(|n| tz.from_local_datetime(&n).earliest()) {
                    Some(dt) => format!("UNTIL={}", dt.with_timezone(&Utc).format("%Y%m%dT%H%M%SZ")),
                    None => part.to_string(),
                }
            }
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join(";")
}

// ---------- Conversió a Meeting ----------

/// Treu la part repetitiva que Teams afegeix a la descripció.
fn clean_description(desc: &str) -> String {
    let cut = desc
        .find("________________")
        .or_else(|| desc.find("Microsoft Teams meeting"))
        .or_else(|| desc.find("Reunió del Microsoft Teams"))
        .or_else(|| desc.find("Reunión de Microsoft Teams"))
        .unwrap_or(desc.len());
    let text: String = desc[..cut]
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let mut out: String = text.chars().take(600).collect();
    if text.chars().count() > 600 {
        out.push('…');
    }
    out
}

fn person(p: &Prop) -> Option<String> {
    p.param("CN")
        .map(|c| c.trim_matches('"').to_string())
        .filter(|c| !c.trim().is_empty())
        .or_else(|| {
            let v = p.value.trim();
            let v = v.strip_prefix("mailto:").or_else(|| v.strip_prefix("MAILTO:")).unwrap_or(v);
            (!v.is_empty()).then(|| v.to_string())
        })
}

struct Template {
    uid: String,
    subject: String,
    location: String,
    organizer: String,
    attendees: Vec<String>,
    preview: String,
    join_url: Option<String>,
    show_as: String,
    is_cancelled: bool,
    is_all_day: bool,
}

impl Template {
    fn from_event(ev: &VEvent, all_day: bool) -> Self {
        let subject = ev.text("SUMMARY");
        let location = ev.text("LOCATION");
        let description = ev.text("DESCRIPTION");
        let organizer = ev.get("ORGANIZER").and_then(person).unwrap_or_default();
        let attendees = ev
            .all("ATTENDEE")
            .filter_map(person)
            .filter(|a| *a != organizer)
            .collect();
        let join_url = ev
            .get("X-MICROSOFT-SKYPETEAMSMEETINGURL")
            .map(|p| p.value.trim().to_string())
            .filter(|u| u.starts_with("https://"))
            .or_else(|| find_meeting_url(&location))
            .or_else(|| find_meeting_url(&description));
        let lower = subject.to_lowercase();
        let is_cancelled = ev.text("STATUS").eq_ignore_ascii_case("CANCELLED")
            || ["canceled:", "cancelled:", "cancelado:", "cancel·lat:", "cancel·lada:"]
                .iter()
                .any(|p| lower.starts_with(p));
        Self {
            uid: ev.text("UID"),
            subject: if subject.trim().is_empty() { "(Sense títol)".into() } else { subject },
            location,
            organizer,
            attendees,
            preview: clean_description(&description),
            join_url,
            show_as: ev.text("X-MICROSOFT-CDO-BUSYSTATUS").to_lowercase(),
            is_cancelled,
            is_all_day: all_day
                || ev.text("X-MICROSOFT-CDO-ALLDAYEVENT").eq_ignore_ascii_case("TRUE"),
        }
    }

    fn instance(&self, start: DateTime<Utc>, dur: Duration) -> Meeting {
        Meeting {
            id: self.uid.clone(),
            subject: self.subject.clone(),
            start,
            end: start + dur,
            location: self.location.clone(),
            organizer: self.organizer.clone(),
            attendees: self.attendees.clone(),
            preview: self.preview.clone(),
            join_url: self.join_url.clone(),
            web_link: Some("https://outlook.office.com/calendar/".into()),
            response: String::new(),
            show_as: self.show_as.clone(),
            is_cancelled: self.is_cancelled,
            is_all_day: self.is_all_day,
        }
    }
}

fn event_duration(ev: &VEvent, start: DateTime<Tz>, all_day: bool) -> Duration {
    if let Some((end, _)) = ev.get("DTEND").and_then(parse_dt) {
        return end - start;
    }
    if let Some(d) = ev.get("DURATION").and_then(|p| parse_duration(p.value.trim())) {
        return d;
    }
    if all_day { Duration::days(1) } else { Duration::zero() }
}

pub fn parse_calendar(
    text: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<Meeting>> {
    let events = parse_events(text);

    // Instàncies modificades individualment (RECURRENCE-ID) que substitueixen l'original.
    let mut overridden: HashSet<(String, i64)> = HashSet::new();
    for ev in &events {
        if let Some((rid, _)) = ev.get("RECURRENCE-ID").and_then(parse_dt) {
            overridden.insert((ev.text("UID"), rid.timestamp()));
        }
    }

    let mut out = Vec::new();
    let mut seen: HashMap<(String, i64), usize> = HashMap::new();
    for ev in &events {
        let Some((start, all_day)) = ev.get("DTSTART").and_then(parse_dt) else { continue };
        let dur = event_duration(ev, start, all_day);
        let tpl = Template::from_event(ev, all_day);
        let in_window = |s: DateTime<Utc>| s + dur > from && s < to;

        let rrule = ev.get("RRULE").filter(|_| ev.get("RECURRENCE-ID").is_none());
        let starts: Vec<DateTime<Utc>> = match rrule {
            None => vec![start.with_timezone(&Utc)],
            Some(rule) => {
                let tz = start.timezone();
                let expanded = (|| -> Result<Vec<DateTime<Utc>>> {
                    let rule: RRule<Unvalidated> = normalize_rrule(&rule.value, tz)
                        .parse()
                        .map_err(|e| anyhow!("{e}"))?;
                    let set = rule
                        .build(start)
                        .map_err(|e| anyhow!("{e}"))?
                        .after((from - dur).with_timezone(&Tz::UTC))
                        .before(to.with_timezone(&Tz::UTC));
                    let mut dates: Vec<DateTime<Utc>> =
                        set.all(1000).dates.iter().map(|d| d.with_timezone(&Utc)).collect();
                    dates.extend(parse_dt_list(ev.all("RDATE")));
                    let ex: HashSet<i64> =
                        parse_dt_list(ev.all("EXDATE")).iter().map(|d| d.timestamp()).collect();
                    dates.retain(|d| !ex.contains(&d.timestamp()));
                    Ok(dates)
                })();
                match expanded {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("No s'ha pogut expandir la recurrència de «{}»: {e:#}", tpl.subject);
                        vec![start.with_timezone(&Utc)]
                    }
                }
            }
        };

        for s in starts {
            if !in_window(s) {
                continue;
            }
            if rrule.is_some() && overridden.contains(&(tpl.uid.clone(), s.timestamp())) {
                continue;
            }
            let m = tpl.instance(s, dur);
            // Evita duplicats exactes (mateix UID i hora).
            match seen.get(&(m.id.clone(), s.timestamp())) {
                Some(&i) => out[i] = m,
                None => {
                    seen.insert((m.id.clone(), s.timestamp()), out.len());
                    out.push(m);
                }
            }
        }
    }
    out.sort_by_key(|m| m.start);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
BEGIN:VTIMEZONE\r
TZID:Romance Standard Time\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
UID:weekly-1\r
SUMMARY:Daily de l'equip\r
DTSTART;TZID=Romance Standard Time:20261102T093000\r
DTEND;TZID=Romance Standard Time:20261102T094500\r
RRULE:FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20270101T000000Z\r
EXDATE;TZID=Romance Standard Time:20261209T093000\r
ORGANIZER;CN=\"Puig, Anna\":mailto:anna@example.com\r
ATTENDEE;CN=Joan Serra;ROLE=REQ-PARTICIPANT:mailto:joan@example.com\r
DESCRIPTION:Ordre del dia\\, punts oberts\\nSegona línia\\n________________\r
 ________________\\nMicrosoft Teams meeting\\nJoin: <https://teams.microsoft.c\r
 om/l/meetup-join/19%3ameeting_abc%40thread.v2/0?context=x>\\n\r
X-MICROSOFT-CDO-BUSYSTATUS:BUSY\r
BEGIN:VALARM\r
ACTION:DISPLAY\r
DESCRIPTION:Reminder\r
END:VALARM\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:weekly-1\r
RECURRENCE-ID;TZID=Romance Standard Time:20261207T093000\r
SUMMARY:Daily de l'equip (moguda)\r
DTSTART;TZID=Romance Standard Time:20261207T110000\r
DTEND;TZID=Romance Standard Time:20261207T111500\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:allday\r
SUMMARY:Festiu\r
DTSTART;VALUE=DATE:20261208\r
DTEND;VALUE=DATE:20261209\r
END:VEVENT\r
END:VCALENDAR\r
";

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn expands_recurrence_with_exceptions() {
        let ms = parse_calendar(SAMPLE, utc("2026-12-02T00:00:00Z"), utc("2026-12-12T00:00:00Z"))
            .unwrap();
        let daily: Vec<_> = ms.iter().filter(|m| m.id == "weekly-1").collect();
        // dc 2, dl 7 (moguda a les 11:00), [dc 9 exclòs]
        let starts: Vec<String> = daily.iter().map(|m| m.start.to_rfc3339()).collect();
        assert_eq!(
            starts,
            vec!["2026-12-02T08:30:00+00:00", "2026-12-07T10:00:00+00:00"],
            "{daily:#?}"
        );
        assert_eq!(daily[1].subject, "Daily de l'equip (moguda)");
        let m = daily[0];
        assert_eq!(m.end - m.start, Duration::minutes(15));
        assert_eq!(m.organizer, "Puig, Anna");
        assert_eq!(m.attendees, vec!["Joan Serra".to_string()]);
        assert_eq!(m.preview, "Ordre del dia, punts oberts\nSegona línia");
        assert_eq!(
            m.join_url.as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc%40thread.v2/0?context=x")
        );
        assert_eq!(m.show_as, "busy");
        assert!(ms.iter().any(|m| m.id == "allday" && m.is_all_day));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("P1D"), Some(Duration::days(1)));
    }
}
