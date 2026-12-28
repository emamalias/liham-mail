//! Thin layer over async-imap: signing in, listing folders, fetching.

use crate::model::*;
use crate::{mime, net};
use anyhow::{Context, Result, anyhow, bail};
use async_imap::types::{Flag, NameAttribute};
use futures::{StreamExt, TryStreamExt};
use std::time::Duration;
use tokio::time::timeout;

pub type Session = async_imap::Session<net::Stream>;

/// No single command may hang longer than this without the line being dropped.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct AuthError(pub String);

/// Servers also say NO when they are busy or see too many sign-ins. Only a
/// real complaint about the account may ask the person for a password again.
fn refusal(host: &str, raw: &str) -> anyhow::Error {
    // async-imap hands over `code: .., info: Some("..")`.
    let said = raw.split_once("info: Some(\"").and_then(|(_, r)| r.rsplit_once("\")")).map_or(raw, |(t, _)| t);
    let said = said.replace("\\\"", "\"");
    let low = raw.to_lowercase();
    let passing = [
        "too many",
        "unavailable",
        "temporar",
        "try again",
        "limit",
        "inuse",
        "in use",
        "busy",
        "throttl",
        "bandwidth",
        "system error",
        "internal",
    ];
    if low.contains("privacyrequired") {
        anyhow!("{host} only accepts a password over an encrypted connection. Choose SSL/TLS or STARTTLS.")
    } else if passing.iter().any(|w| low.contains(w)) {
        anyhow!("{host} isn't accepting sign-ins right now: {said}")
    } else {
        AuthError(said).into()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Caps {
    pub idle: bool,
    pub mv: bool,
    pub condstore: bool,
    pub uidplus: bool,
}

pub async fn limit<T, E: Into<anyhow::Error>>(f: impl Future<Output = Result<T, E>>) -> Result<T> {
    timeout(COMMAND_TIMEOUT, f).await.map_err(|_| anyhow!("The mail server stopped answering"))?.map_err(Into::into)
}

pub async fn connect(config: &AccountConfig, password: &str) -> Result<(Session, Caps)> {
    let server = &config.imap;
    let tcp = net::tcp(server).await?;
    let client = match server.security {
        Security::Tls => {
            let mut c = async_imap::Client::new(net::tls(&server.host, tcp).await?);
            limit(c.read_response()).await?.context("The mail server closed the connection")?;
            c
        }
        Security::Plain => {
            let mut c = async_imap::Client::new(Box::new(tcp) as net::Stream);
            limit(c.read_response()).await?.context("The mail server closed the connection")?;
            c
        }
        Security::StartTls => {
            let mut c = async_imap::Client::new(tcp);
            limit(c.read_response()).await?.context("The mail server closed the connection")?;
            limit(c.run_command_and_check_ok("STARTTLS", None))
                .await
                .with_context(|| format!("{} doesn't offer encryption on this port", server.host))?;
            // into_inner drops whatever was buffered, so nothing injected
            // before the handshake can be mistaken for the server's words.
            async_imap::Client::new(net::tls(&server.host, c.into_inner()).await?)
        }
    };
    let login = timeout(COMMAND_TIMEOUT, client.login(&config.username, password))
        .await
        .map_err(|_| anyhow!("The mail server stopped answering"))?;
    let mut session = match login {
        Ok(s) => s,
        Err((async_imap::error::Error::No(m), _)) => return Err(refusal(&config.imap.host, &m)),
        Err((e, _)) => return Err(e.into()),
    };
    let caps = limit(session.capabilities()).await?;
    let caps = Caps {
        idle: caps.has_str("IDLE"),
        mv: caps.has_str("MOVE"),
        condstore: caps.has_str("CONDSTORE") || caps.has_str("QRESYNC"),
        uidplus: caps.has_str("UIDPLUS"),
    };
    Ok((session, caps))
}

fn attribute_role(attrs: &[NameAttribute<'_>]) -> Option<Role> {
    attrs.iter().find_map(|a| match a {
        NameAttribute::All | NameAttribute::Archive => Some(Role::Archive),
        NameAttribute::Drafts => Some(Role::Drafts),
        NameAttribute::Junk => Some(Role::Spam),
        NameAttribute::Sent => Some(Role::Sent),
        NameAttribute::Trash => Some(Role::Trash),
        _ => None,
    })
}

/// Servers without special-use attributes are recognised by common names.
fn name_role(name: &str) -> Role {
    match name.to_lowercase().as_str() {
        "sent" | "sent items" | "sent messages" | "sent mail" | "gesendet" | "envoyés" | "enviados" => Role::Sent,
        "drafts" | "draft" | "entwürfe" | "brouillons" | "borradores" => Role::Drafts,
        "trash" | "deleted items" | "deleted messages" | "bin" | "papierkorb" | "corbeille" | "papelera" => Role::Trash,
        "spam" | "junk" | "junk e-mail" | "junk email" | "bulk mail" => Role::Spam,
        "archive" | "archives" | "all mail" => Role::Archive,
        _ => Role::Other,
    }
}

/// (server path, readable name, role)
pub async fn folders(s: &mut Session) -> Result<Vec<(String, String, Role)>> {
    let names: Vec<_> = limit(async { s.list(None, Some("*")).await?.try_collect::<Vec<_>>().await }).await?;
    let mut out: Vec<(String, String, Role)> = Vec::new();
    for by_attribute in [true, false] {
        for n in &names {
            let attrs = n.attributes();
            // Gmail's Starred and Important are views of other folders.
            let skip = attrs.iter().any(|a| {
                matches!(a, NameAttribute::NoSelect | NameAttribute::Flagged)
                    || matches!(a, NameAttribute::Extension(x) if x.eq_ignore_ascii_case("\\important") || x.eq_ignore_ascii_case("\\nonexistent"))
            });
            if skip || out.iter().any(|o| o.0 == n.name()) {
                continue;
            }
            let decoded = decode_utf7(n.name());
            let leaf = n.delimiter().and_then(|d| decoded.rsplit(d).next()).unwrap_or(&decoded).to_string();
            let mut role = if n.name().eq_ignore_ascii_case("INBOX") {
                Role::Inbox
            } else {
                match attribute_role(attrs) {
                    Some(r) => r,
                    None if by_attribute => continue,
                    None => name_role(&leaf),
                }
            };
            // One folder per role; a second candidate is an ordinary folder.
            if role != Role::Other && out.iter().any(|o| o.2 == role) {
                role = Role::Other;
            }
            let name = if role == Role::Inbox { "Inbox".into() } else { mime::clean(&leaf) };
            out.push((n.name().to_string(), name, role));
        }
    }
    Ok(out)
}

/// IMAP's modified UTF-7 (RFC 3501 §5.1.3).
pub fn decode_utf7(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let Some(end) = rest.find('-') else {
            out.push('&');
            break;
        };
        if end == 0 {
            out.push('&');
        } else {
            let (mut bits, mut n, mut units) = (0u32, 0, Vec::new());
            for c in rest[..end].bytes() {
                let v = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' => 62,
                    b',' => 63,
                    _ => continue,
                };
                bits = (bits << 6 | v as u32) & 0x3f_ffff;
                n += 6;
                if n >= 16 {
                    n -= 16;
                    units.push((bits >> n) as u16);
                }
            }
            out.push_str(&String::from_utf16_lossy(&units));
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

/// (seen, flagged, answered)
pub fn flags<'a>(f: impl Iterator<Item = Flag<'a>>) -> (bool, bool, bool) {
    f.fold((false, false, false), |mut a, f| {
        match f {
            Flag::Seen => a.0 = true,
            Flag::Flagged => a.1 = true,
            Flag::Answered => a.2 = true,
            _ => {}
        }
        a
    })
}

const HEADERS: &str = "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (DATE FROM TO CC REPLY-TO SUBJECT MESSAGE-ID REFERENCES IN-REPLY-TO CONTENT-TYPE)])";

/// Headers for a UID set, or for a sequence set when `by_uid` is false.
pub async fn fetch_headers(s: &mut Session, set: &str, by_uid: bool) -> Result<Vec<NewMessage>> {
    let list: Vec<_> = limit(async {
        if by_uid {
            s.uid_fetch(set, HEADERS).await?.try_collect::<Vec<_>>().await
        } else {
            s.fetch(set, HEADERS).await?.try_collect::<Vec<_>>().await
        }
    })
    .await?;
    let mut out = Vec::with_capacity(list.len());
    for f in list {
        let (Some(uid), Some(head)) = (f.uid, section(&f)) else { continue };
        let mut m = mime::header_info(head).unwrap_or_default();
        m.uid = uid;
        m.size = f.size.unwrap_or(0) as i64;
        (m.seen, m.flagged, m.answered) = flags(f.flags());
        let received = f.internal_date().map(|d| d.timestamp()).unwrap_or(0);
        // The Date header is the sender's claim; don't let it pin mail to the
        // top of the list from the future.
        if m.date <= 0 || (received > 0 && m.date > received + 86_400) {
            m.date = received;
        }
        let head = String::from_utf8_lossy(head).to_ascii_lowercase();
        m.has_attachments = head.contains("multipart/mixed");
        out.push(m);
    }
    Ok(out)
}

fn section(f: &async_imap::types::Fetch) -> Option<&[u8]> {
    f.header().or_else(|| f.body())
}

/// Whole messages, handed over one at a time to keep memory flat.
pub async fn fetch_bodies(s: &mut Session, uids: &[u32], mut each: impl FnMut(u32, &[u8]) -> Result<()>) -> Result<()> {
    if uids.is_empty() {
        return Ok(());
    }
    let mut stream = limit(s.uid_fetch(set(uids), "(UID BODY.PEEK[])")).await?;
    while let Some(f) = timeout(COMMAND_TIMEOUT, stream.next()).await.map_err(|_| anyhow!("The mail server stopped answering"))? {
        let f = f?;
        if let (Some(uid), Some(body)) = (f.uid, f.body()) {
            each(uid, body)?;
        }
    }
    Ok(())
}

/// Compact a list of UIDs into IMAP ranges.
pub fn set(uids: &[u32]) -> String {
    let mut v = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j + 1 < v.len() && v[j + 1] == v[j] + 1 {
            j += 1;
        }
        out.push(if i == j { v[i].to_string() } else { format!("{}:{}", v[i], v[j]) });
        i = j + 1;
    }
    out.join(",")
}

/// Carry out a queued change on the selected folder.
pub async fn apply(s: &mut Session, caps: Caps, uids: &[u32], op: &Op, target: Option<&str>) -> Result<()> {
    let set = set(uids);
    let store = async |s: &mut Session, q: &str| -> Result<()> {
        limit(async { s.uid_store(&set, q).await?.try_for_each(|_| async { Ok(()) }).await }).await
    };
    match op {
        Op::Seen(true) => store(s, "+FLAGS.SILENT (\\Seen)").await,
        Op::Seen(false) => store(s, "-FLAGS.SILENT (\\Seen)").await,
        Op::Flagged(true) => store(s, "+FLAGS.SILENT (\\Flagged)").await,
        Op::Flagged(false) => store(s, "-FLAGS.SILENT (\\Flagged)").await,
        Op::MoveRole(_) | Op::MoveFolder(_) => {
            let target = target.context("This account has no such folder")?;
            if caps.mv {
                return limit(s.uid_mv(&set, target)).await;
            }
            limit(s.uid_copy(&set, target)).await?;
            store(s, "+FLAGS.SILENT (\\Deleted)").await?;
            expunge(s, caps, &set).await
        }
        Op::Expunge => {
            store(s, "+FLAGS.SILENT (\\Deleted)").await?;
            expunge(s, caps, &set).await
        }
    }
}

/// Without UIDPLUS an expunge would also remove messages another client marked,
/// so they are left flagged as deleted instead.
async fn expunge(s: &mut Session, caps: Caps, set: &str) -> Result<()> {
    if caps.uidplus {
        limit(async { s.uid_expunge(set).await?.try_for_each(|_| async { Ok(()) }).await }).await?;
    }
    Ok(())
}

/// Try both servers so a typo shows up while the form is still open.
pub async fn check(config: &AccountConfig, password: &str) -> Result<()> {
    let (mut s, _) = match connect(config, password).await {
        Ok(ok) => ok,
        Err(e) if e.is::<AuthError>() => {
            let said = e.to_string();
            let host = &config.imap.host;
            if host.ends_with(".gmail.com") {
                let n = password.chars().count();
                if n != 16 {
                    bail!(
                        "Google didn't accept this password. An app password has 16 letters, and this one has {n} characters. Your normal Google password doesn't work here. Google said: {said}"
                    );
                }
                bail!(
                    "Google didn't accept this app password. Check that it was created while signed in as {}, or create a new one. Google said: {said}",
                    config.username
                );
            }
            if password.trim() != password {
                bail!(
                    "{host} refused the user name or password. The password you entered starts or ends with a space; remove it and try again."
                );
            }
            bail!(
                "{host} answered, but refused the user name or password. The server and port are right, so check those two. It said: {said}"
            )
        }
        Err(e) => return Err(e),
    };
    limit(s.logout()).await.ok();
    crate::send::check(config, password).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_server_is_not_a_wrong_password() {
        let auth = |s| refusal("h", s).is::<AuthError>();
        assert!(auth(r#"code: None, info: Some("[AUTHENTICATIONFAILED] Invalid credentials (Failure)")"#));
        assert!(auth(r#"code: Some(Alert), info: Some("Application-specific password required")"#));
        assert!(!auth(r#"code: Some(Alert), info: Some("Too many simultaneous connections. (Failure)")"#));
        assert!(!auth(r#"code: None, info: Some("[UNAVAILABLE] Temporary System Error")"#));
        assert!(!auth(r#"code: None, info: Some("[PRIVACYREQUIRED] Plaintext authentication disallowed")"#));
        let e = refusal("h", r#"code: None, info: Some("Invalid \"x\"")"#);
        assert_eq!(e.to_string(), r#"Invalid "x""#);
    }

    #[test]
    fn folder_names_and_uid_sets() {
        assert_eq!(decode_utf7("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode_utf7("R&-D"), "R&D");
        assert_eq!(decode_utf7("&2D3eAA-"), "😀");
        assert_eq!(decode_utf7("&broken"), "&broken");
        assert_eq!(set(&[5, 1, 2, 3, 9, 2]), "1:3,5,9");
    }
}
