//! Finding a provider's servers from an address. Only the domain ever leaves
//! this computer, never the full address.

use crate::model::{Security, ServerConfig};
use anyhow::{Context, Result};
use std::time::Duration;
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovered {
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    /// Shown while adding the account, e.g. that an app password is needed.
    pub hint: Option<&'static str>,
}

fn server(host: &str, port: u16) -> ServerConfig {
    let security = if port == 587 || port == 143 { Security::StartTls } else { Security::Tls };
    ServerConfig { host: host.into(), port, security }
}

const GOOGLE: &str =
    "Google needs an app password here. Turn on 2-Step Verification, then create one at myaccount.google.com/apppasswords.";
const ICLOUD: &str = "Apple needs an app-specific password. Create one at account.apple.com under Sign-In and Security.";
const YAHOO: &str = "Yahoo needs an app password. Create one in your Yahoo account under Security.";
const FASTMAIL: &str = "Fastmail needs an app password. Create one in Settings under Privacy & Security.";
const MICROSOFT: &str =
    "Microsoft only accepts sign-in through a browser, which Liham doesn't support yet. This account will probably be refused.";
const ZOHO: &str = "If you use two-factor sign-in, create an app-specific password in your Zoho account.";

fn known(domain: &str) -> Option<Discovered> {
    let (imap, smtp, hint) = match domain {
        "gmail.com" | "googlemail.com" => (("imap.gmail.com", 993), ("smtp.gmail.com", 465), Some(GOOGLE)),
        "icloud.com" | "me.com" | "mac.com" => (("imap.mail.me.com", 993), ("smtp.mail.me.com", 587), Some(ICLOUD)),
        "yahoo.com" | "ymail.com" | "rocketmail.com" => (("imap.mail.yahoo.com", 993), ("smtp.mail.yahoo.com", 465), Some(YAHOO)),
        "aol.com" => (("imap.aol.com", 993), ("smtp.aol.com", 465), Some(YAHOO)),
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => {
            (("outlook.office365.com", 993), ("smtp-mail.outlook.com", 587), Some(MICROSOFT))
        }
        "fastmail.com" | "fastmail.fm" => (("imap.fastmail.com", 993), ("smtp.fastmail.com", 465), Some(FASTMAIL)),
        "zoho.com" => (("imap.zoho.com", 993), ("smtp.zoho.com", 465), Some(ZOHO)),
        "zoho.eu" => (("imap.zoho.eu", 993), ("smtp.zoho.eu", 465), Some(ZOHO)),
        "gmx.com" => (("imap.gmx.com", 993), ("mail.gmx.com", 587), None),
        "gmx.net" | "gmx.de" => (("imap.gmx.net", 993), ("mail.gmx.net", 587), None),
        "web.de" => (("imap.web.de", 993), ("smtp.web.de", 587), None),
        "yandex.com" | "yandex.ru" => (("imap.yandex.com", 993), ("smtp.yandex.com", 465), None),
        "mailbox.org" => (("imap.mailbox.org", 993), ("smtp.mailbox.org", 465), None),
        "posteo.de" | "posteo.net" => (("posteo.de", 993), ("posteo.de", 465), None),
        _ => return None,
    };
    Some(Discovered { imap: server(imap.0, imap.1), smtp: server(smtp.0, smtp.1), hint })
}

/// What to know before signing in at a well-known provider, without asking anyone.
pub fn hint(domain: &str) -> Option<&'static str> {
    known(&domain.trim().to_lowercase()).and_then(|d| d.hint)
}

/// These providers show app passwords in groups of four. The gaps, often
/// non-breaking spaces, are copied along but are not part of the password.
pub fn tidy_password(imap_host: &str, password: &str) -> Zeroizing<String> {
    let host = imap_host.to_ascii_lowercase();
    let grouped = ["gmail.com", "googlemail.com", "yahoo.com", "aol.com", "fastmail.com"]
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.')));
    if !grouped {
        return Zeroizing::new(password.to_string());
    }
    let invisible = |c: char| c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{feff}');
    Zeroizing::new(password.chars().filter(|c| !invisible(*c)).collect())
}

/// Well-known mail hosts behind custom domains, recognised by their MX.
fn by_mx(mx: &str) -> Option<Discovered> {
    let mx = mx.trim_end_matches('.').to_lowercase();
    let provider = [
        ("google.com", "gmail.com"),
        ("googlemail.com", "gmail.com"),
        ("outlook.com", "outlook.com"),
        ("messagingengine.com", "fastmail.com"),
        ("zoho.com", "zoho.com"),
        ("zoho.eu", "zoho.eu"),
        ("icloud.com", "icloud.com"),
        ("mailbox.org", "mailbox.org"),
        ("yandex.net", "yandex.com"),
    ]
    .iter()
    .find(|(suffix, _)| mx == *suffix || mx.ends_with(&format!(".{suffix}")))?;
    known(provider.1)
}

pub async fn discover(email: &str) -> Result<Option<Discovered>> {
    let domain = email.rsplit_once('@').map(|p| p.1.trim().to_lowercase()).context("That isn't an email address")?;
    if let Some(d) = known(&domain) {
        return Ok(Some(d));
    }
    // Ask everywhere at once, then take the most trustworthy answer.
    let own = fetch(format!("https://autoconfig.{domain}/mail/config-v1.1.xml"));
    let well_known = fetch(format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"));
    let ispdb = fetch(format!("https://autoconfig.thunderbird.net/v1.1/{domain}"));
    let (own, well_known, dns, ispdb) = tokio::join!(own, well_known, dns(&domain), ispdb);
    Ok(own.or(well_known).or(dns).or(ispdb))
}

async fn fetch(url: String) -> Option<Discovered> {
    let client = crate::images::client().ok()?;
    let res = client.get(url).timeout(Duration::from_secs(6)).send().await.ok()?.error_for_status().ok()?;
    if res.content_length().unwrap_or(0) > 200_000 {
        return None;
    }
    parse(&res.text().await.ok()?)
}

async fn dns(domain: &str) -> Option<Discovered> {
    use hickory_resolver::proto::rr::RData;
    let resolver = hickory_resolver::Resolver::builder_tokio().ok()?.build().ok()?;
    let look = async {
        let srv = async |name: String| -> Option<(String, u16)> {
            let found = resolver.srv_lookup(format!("{name}.{domain}.")).await.ok()?;
            found.answers().iter().find_map(|r| match &r.data {
                RData::SRV(s) if s.port != 0 => {
                    let host = s.target.to_utf8();
                    let host = host.trim_end_matches('.');
                    (!host.is_empty()).then(|| (host.to_string(), s.port))
                }
                _ => None,
            })
        };
        let (imap, smtps, submission, mx) = tokio::join!(
            srv("_imaps._tcp".into()),
            srv("_submissions._tcp".into()),
            srv("_submission._tcp".into()),
            resolver.mx_lookup(format!("{domain}."))
        );
        if let (Some(i), Some(s)) = (imap, smtps.or(submission)) {
            return Some(Discovered {
                imap: ServerConfig { host: i.0, port: i.1, security: Security::Tls },
                smtp: server(&s.0, s.1),
                hint: None,
            });
        }
        mx.ok()?.answers().iter().find_map(|r| match &r.data {
            RData::MX(m) => by_mx(&m.exchange.to_utf8()),
            _ => None,
        })
    };
    tokio::time::timeout(Duration::from_secs(6), look).await.ok()?
}

/// A best guess for the manual form when nothing was found.
pub fn guess(email: &str) -> Discovered {
    let domain = email.rsplit_once('@').map(|p| p.1).unwrap_or("example.com");
    Discovered { imap: server(&format!("imap.{domain}"), 993), smtp: server(&format!("smtp.{domain}"), 465), hint: None }
}

/// The small part of Mozilla's autoconfig format that we need. Entries without
/// encryption are skipped.
fn parse(xml: &str) -> Option<Discovered> {
    let pick = |tag: &str, kind: &str| -> Option<ServerConfig> {
        let mut rest = xml;
        while let Some(start) = rest.find(&format!("<{tag}")) {
            let block = &rest[start..];
            let end = block.find(&format!("</{tag}>"))?;
            let (body, next) = (&block[..end], &block[end..]);
            rest = next;
            let head = &body[..body.find('>')?];
            if !head.contains(&format!("\"{kind}\"")) {
                continue;
            }
            let text = |t: &str| {
                let s = body.find(&format!("<{t}>"))? + t.len() + 2;
                Some(body[s..s + body[s..].find('<')?].trim().to_string())
            };
            let security = match text("socketType").as_deref() {
                Some("SSL") => Security::Tls,
                Some("STARTTLS") => Security::StartTls,
                _ => continue,
            };
            let host = text("hostname")?;
            if host.contains(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-')) {
                continue;
            }
            return Some(ServerConfig { host, port: text("port")?.parse().ok()?, security });
        }
        None
    };
    Some(Discovered { imap: pick("incomingServer", "imap")?, smtp: pick("outgoingServer", "smtp")?, hint: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_app_passwords_lose_their_gaps() {
        let copied = "abcd\u{a0}efgh\u{a0}ijkl mnop \u{200b}\n";
        assert_eq!(*tidy_password("imap.gmail.com", copied), "abcdefghijklmnop");
        assert_eq!(*tidy_password("imap.mail.yahoo.com", copied), "abcdefghijklmnop");
        // Elsewhere a space can be a real part of the password.
        assert_eq!(*tidy_password("mail.x.org", " my pass "), " my pass ");
        assert_eq!(*tidy_password("notgmail.com", "a b"), "a b");
    }

    #[test]
    fn autoconfig_prefers_encrypted_imap() {
        let xml = r#"<clientConfig><emailProvider id="x">
          <incomingServer type="pop3"><hostname>pop.x.org</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
          <incomingServer type="imap"><hostname>plain.x.org</hostname><port>143</port><socketType>plain</socketType></incomingServer>
          <incomingServer type="imap"><hostname>imap.x.org</hostname><port>993</port><socketType>SSL</socketType></incomingServer>
          <outgoingServer type="smtp"><hostname>smtp.x.org</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>
        </emailProvider></clientConfig>"#;
        let d = parse(xml).unwrap();
        assert_eq!(d.imap, server("imap.x.org", 993));
        assert_eq!(d.smtp, server("smtp.x.org", 587));
        assert!(parse("<html>not found</html>").is_none());
        assert!(parse("<incomingServer type=\"imap\"").is_none());
    }

    #[test]
    fn custom_domains_are_recognised_by_mx() {
        assert_eq!(by_mx("ASPMX.L.GOOGLE.COM.").unwrap().imap.host, "imap.gmail.com");
        assert!(by_mx("mx.notgoogle.com.").is_none());
    }
}
