//! Building and submitting outgoing mail.

use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use lettre::address::Envelope;
use lettre::message::header::{ContentType, InReplyTo, References};
use lettre::message::{Attachment as Part, Mailbox, Mailboxes, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use std::time::Duration;

/// Most providers refuse anything bigger once it is base64 encoded.
pub const MAX_ATTACHMENTS: u64 = 25 * 1024 * 1024;

pub struct Built {
    pub mime: Vec<u8>,
    pub from: String,
    pub recipients: Vec<String>,
}

pub fn parse_recipients(input: &str) -> Result<Vec<Mailbox>> {
    let input = input.replace([';', '\n'], ",");
    let mut out = Vec::new();
    // Split on commas outside quotes, so "Cruz, Ana" <a@b.c> stays whole.
    let (mut part, mut quoted) = (String::new(), false);
    for c in input.chars().chain([',']) {
        match c {
            '"' => {
                quoted = !quoted;
                part.push(c);
            }
            ',' if !quoted => {
                let p = part.trim();
                if !p.is_empty() {
                    out.push(p.parse::<Mailbox>().map_err(|_| anyhow!("“{p}” isn't a valid email address"))?);
                }
                part.clear();
            }
            _ => part.push(c),
        }
    }
    if !part.trim().is_empty() {
        bail!("“{}” isn't a valid email address", part.trim());
    }
    Ok(out)
}

fn guess_mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "ics" => "text/calendar",
        _ => "application/octet-stream",
    }
}

/// Reads attachments from disk, so call it off the UI thread.
pub fn build(draft: &Draft, account: &AccountConfig) -> Result<Built> {
    let (to, cc, bcc) = (parse_recipients(&draft.to)?, parse_recipients(&draft.cc)?, parse_recipients(&draft.bcc)?);
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        bail!("Add at least one recipient");
    }
    let name = account.display_name.trim();
    let from =
        Mailbox::new((!name.is_empty()).then(|| name.to_string()), account.email.parse().context("The account's own address isn't valid")?);
    let domain = account.email.rsplit_once('@').map(|p| p.1).unwrap_or("localhost");
    let mut recipients: Vec<String> = Vec::new();
    for m in to.iter().chain(&cc).chain(&bcc) {
        let a = m.email.to_string();
        if !recipients.contains(&a) {
            recipients.push(a);
        }
    }
    let mut b = lettre::Message::builder()
        .from(from)
        // A random id under the sender's own domain; no hostname leaks.
        .message_id(Some(format!("<{}@{domain}>", uuid::Uuid::new_v4())))
        .date_now()
        .subject(draft.subject.replace(['\r', '\n'], " ").trim());
    if !to.is_empty() {
        b = b.mailbox(lettre::message::header::To::from(Mailboxes::from_iter(to)));
    }
    if !cc.is_empty() {
        b = b.mailbox(lettre::message::header::Cc::from(Mailboxes::from_iter(cc)));
    }
    let clean = |id: &str| id.chars().filter(|c| !c.is_whitespace() && !matches!(c, '<' | '>')).collect::<String>();
    if let Some(id) = draft.in_reply_to.as_deref().map(clean).filter(|i| !i.is_empty()) {
        b = b.header(InReplyTo::from(format!("<{id}>")));
    }
    let refs: Vec<String> = draft.references.iter().map(|r| clean(r)).filter(|r| !r.is_empty()).map(|r| format!("<{r}>")).collect();
    if !refs.is_empty() {
        b = b.header(References::from(refs.join(" ")));
    }
    let text = SinglePart::builder().header(ContentType::TEXT_PLAIN).body(draft.body.clone());
    let message = if draft.attachments.is_empty() {
        b.singlepart(text)?
    } else {
        let mut parts = MultiPart::mixed().singlepart(text);
        let mut total = 0;
        for path in &draft.attachments {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("attachment").to_string();
            total += std::fs::metadata(path).with_context(|| format!("“{name}” can't be opened"))?.len();
            if total > MAX_ATTACHMENTS {
                bail!("The attachments are larger than 25 MB, which most mail servers refuse");
            }
            let data = std::fs::read(path).with_context(|| format!("“{name}” can't be opened"))?;
            let kind = ContentType::parse(guess_mime(&name)).unwrap();
            parts = parts.singlepart(Part::new(name).body(data, kind));
        }
        b.multipart(parts)?
    };
    Ok(Built { mime: message.formatted(), from: account.email.clone(), recipients })
}

pub enum SendError {
    /// Worth trying again by itself.
    Later(String),
    /// Needs the person's attention.
    Refused(String),
}

fn transport(server: &ServerConfig, user: &str, password: &str) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let tls = || TlsParameters::builder(server.host.clone()).build_rustls();
    let tls = match server.security {
        Security::Tls => Tls::Wrapper(tls()?),
        // Required, never opportunistic: no fallback to plain text.
        Security::StartTls => Tls::Required(tls()?),
        Security::Plain => Tls::None,
    };
    let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host)
        .port(server.port)
        .tls(tls)
        .timeout(Some(Duration::from_secs(60)));
    if !password.is_empty() {
        b = b.credentials(Credentials::new(user.to_string(), password.to_string()));
    }
    Ok(b.build())
}

pub async fn check(config: &AccountConfig, password: &str) -> Result<()> {
    let t = transport(&config.smtp, &config.username, password)?;
    match t.test_connection().await {
        Ok(true) => Ok(()),
        Ok(false) => bail!("{} isn't ready to send mail", config.smtp.host),
        Err(e) if e.is_permanent() => {
            let said = std::error::Error::source(&e).map_or_else(|| e.to_string(), |s| s.to_string());
            bail!("{} refused the user name or password: {said}", config.smtp.host)
        }
        Err(e) => Err(anyhow!(e).context(format!("Couldn't connect to {} for sending", config.smtp.host))),
    }
}

pub async fn send(config: &AccountConfig, password: &str, from: &str, to: &[String], mime: &[u8]) -> Result<(), SendError> {
    let refused = |e: &dyn std::fmt::Display| SendError::Refused(e.to_string());
    let to = to.iter().map(|a| a.parse()).collect::<Result<Vec<_>, _>>().map_err(|e| refused(&e))?;
    let envelope = Envelope::new(Some(from.parse().map_err(|e| refused(&e))?), to).map_err(|e| refused(&e))?;
    let t = transport(&config.smtp, &config.username, password).map_err(|e| refused(&e))?;
    match t.send_raw(&envelope, mime).await {
        Ok(_) => Ok(()),
        Err(e) if e.is_permanent() => Err(SendError::Refused(match std::error::Error::source(&e) {
            Some(s) => format!("The server refused it: {s}"),
            None => format!("The server refused it: {e}"),
        })),
        Err(e) => Err(SendError::Later(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountConfig {
        let s = ServerConfig { host: "x".into(), port: 1, security: Security::Tls };
        AccountConfig {
            email: "me@site.org".into(),
            display_name: "Mé".into(),
            username: "me".into(),
            imap: s.clone(),
            smtp: s,
            signature: String::new(),
        }
    }

    #[test]
    fn recipients_and_header_injection() {
        assert_eq!(parse_recipients("\"Cruz, Ana\" <a@b.co>; c@d.co,").unwrap().len(), 2);
        assert!(parse_recipients("nope").is_err());
        let d = Draft {
            to: "a@b.co".into(),
            bcc: "hidden@b.co".into(),
            subject: "Hi\r\nX-Evil: 1".into(),
            body: "Grüße\n".into(),
            in_reply_to: Some("p@q>\r\nX-Evil: 2".into()),
            references: vec!["r@s".into()],
            ..Default::default()
        };
        let b = build(&d, &account()).unwrap();
        let raw = String::from_utf8(b.mime.clone()).unwrap();
        assert_eq!(b.recipients, ["a@b.co", "hidden@b.co"]);
        assert!(!raw.contains("hidden@"), "Bcc must not be in the headers");
        assert!(!raw.lines().any(|l| l.starts_with("X-Evil")), "{raw}");
        assert!(raw.contains("@site.org>"));
        let h = crate::mime::header_info(&b.mime).unwrap();
        assert_eq!(h.from.name, "Mé");
        assert!(h.references.contains(&"r@s".to_string()));
        assert_eq!(crate::mime::parse_body(&b.mime).unwrap().text.trim(), "Grüße");
        assert!(build(&Draft::default(), &account()).is_err());
    }
}
