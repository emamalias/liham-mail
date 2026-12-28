//! Turning raw RFC 5322 bytes into something the UI can show.

use crate::model::*;
use crate::sanitize;
use anyhow::{Context, Result};
use mail_parser::MessageParser;

pub fn header_info(raw: &[u8]) -> Option<NewMessage> {
    let parsed = MessageParser::default().parse_headers(raw)?;
    let msg = parsed.root();
    let list = |l: Option<mail_parser::AddressList<'_>>| -> Vec<Address> {
        l.map(|l| {
            l.mailboxes()
                .map(|m| Address::new(clean(m.name().unwrap_or("")), m.address().unwrap_or("").trim()))
                .filter(|a| !a.email.is_empty())
                .collect()
        })
        .unwrap_or_default()
    };
    let mut references: Vec<String> = Vec::new();
    for ids in [msg.references(), msg.in_reply_to()].into_iter().flatten() {
        for id in ids.iter() {
            let id = id.trim().to_string();
            if !id.is_empty() && !references.contains(&id) {
                references.push(id);
            }
        }
    }
    Some(NewMessage {
        rfc_id: msg.message_id().unwrap_or("").trim().to_string(),
        references,
        from: list(msg.from()).into_iter().next().unwrap_or_default(),
        to: list(msg.to()),
        cc: list(msg.cc()),
        reply_to: list(msg.reply_to()),
        subject: subject(msg.subject().unwrap_or("")),
        date: msg.date().map(|d| d.to_timestamp()).unwrap_or(0),
        ..Default::default()
    })
}

/// Some senders put HTML codes such as `&ndash;` in the subject, where they
/// mean nothing. Decoded before cleaning, so a code can't smuggle anything in.
pub fn subject(s: &str) -> String {
    clean(&html_escape::decode_html_entities(s))
}

/// Strip control and bidi-override characters that could disguise a sender,
/// subject or file name.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}' | '\u{FEFF}'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Make an attachment name safe to use as a single path component.
pub fn safe_file_name(name: &str) -> String {
    let name: String =
        clean(name).chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let name = name.trim_matches(|c| c == '.' || c == ' ');
    if name.is_empty() {
        return "attachment".into();
    }
    // Leave room for " (12)" while keeping the extension.
    if name.len() > 180 {
        let ext = name.rsplit_once('.').map(|(_, e)| e).filter(|e| e.len() <= 10);
        let stem: String = name.chars().take(120).collect();
        return match ext {
            Some(e) => format!("{stem}.{e}"),
            None => stem,
        };
    }
    name.to_string()
}

pub fn parse_body(raw: &[u8]) -> Result<Body> {
    let parsed = MessageParser::default().parse(raw).context("This message is damaged and can't be read")?;
    let msg = parsed.root();

    // Only trust an HTML part that is really there; the parser can also
    // synthesise one from plain text.
    let has_html = msg.html_body().any(|p| p.is_content_type("text", "html"));
    let html_raw = if has_html { Some(msg.html_bodies().map(|b| b.into_owned()).collect::<Vec<_>>().join("\n")) } else { None };
    let text = msg.text_bodies().map(|b| b.into_owned()).collect::<Vec<_>>().join("\n");

    let mut inline = Vec::new();
    let mut attachments = Vec::new();
    for (index, part) in msg.attachments().enumerate() {
        let mime = part
            .content_type()
            .map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")).to_lowercase())
            .unwrap_or_else(|| if part.is_message() { "message/rfc822".into() } else { "application/octet-stream".into() });
        let cid = part.content_id().map(|c| c.trim_matches(|c| c == '<' || c == '>').to_string());
        let data = part.decoded();
        let used_inline = match (&cid, &html_raw) {
            (Some(cid), Some(html)) => mime.starts_with("image/") && html.contains(&format!("cid:{cid}")),
            _ => false,
        };
        if used_inline {
            inline.push((cid.unwrap(), data.to_vec()));
            continue;
        }
        let name = part
            .attachment_name()
            .map(safe_file_name)
            .unwrap_or_else(|| if mime == "message/rfc822" { "message.eml".into() } else { format!("attachment-{}", index + 1) });
        attachments.push(Attachment { index, name, mime, size: data.len() });
    }

    let (html, remote_images) = match html_raw {
        Some(h) => {
            let clean = sanitize::clean_html(&h);
            (Some(clean.html), clean.remote_images)
        }
        None => (None, false),
    };
    let unsubscribe = msg.list_unsubscribe().and_then(|l| {
        let all: Vec<String> = l.mailboxes().filter_map(|m| m.address().map(|a| a.to_string())).collect();
        all.iter().find(|u| u.starts_with("https://")).or_else(|| all.iter().find(|u| u.starts_with("mailto:"))).cloned()
    });
    Ok(Body { html, text, attachments, inline, remote_images, unsubscribe })
}

pub fn attachment_bytes(raw: &[u8], index: usize) -> Result<Vec<u8>> {
    let parsed = MessageParser::default().parse(raw).context("This message is damaged and can't be read")?;
    let part = parsed.root().attachments().nth(index).context("That attachment is no longer there")?;
    Ok(part.decoded().into_owned())
}

/// Plain text for the snippet and the search index.
pub fn plain_text(body: &Body) -> String {
    if body.text.trim().is_empty() { body.html.as_deref().map(sanitize::html_to_text).unwrap_or_default() } else { body.text.clone() }
}

/// Some senders leave HTML comments, mostly for Outlook, in their plain text.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("<!") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = if let Some(inside) = rest.strip_prefix("<!--") {
            inside.find("-->").map(|i| i + 7)
        } else if rest.starts_with("<![") {
            rest.find('>').map(|i| i + 1)
        } else {
            Some(2).inspect(|_| out.push_str("<!"))
        };
        // Never closed: nothing after it is meant to be read.
        let Some(end) = end else { return out };
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

pub fn snippet(text: &str) -> String {
    let text = without_comments(text);
    let mut out = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('>') || line.starts_with("--") {
            continue;
        }
        for word in line.split_whitespace() {
            // Tracking URLs make unreadable previews.
            if word.contains("://") {
                continue;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        if out.chars().count() > 180 {
            break;
        }
    }
    clean(&out).chars().take(180).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_are_neutralised() {
        assert_eq!(safe_file_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("..."), "attachment");
        assert!(safe_file_name(&"a".repeat(500)).len() <= 180);
        assert_eq!(clean("Boss\r\nBcc: x"), "Boss Bcc: x");
    }

    #[test]
    fn html_codes_in_subjects_are_decoded() {
        assert_eq!(header_info(b"Subject: Developer &ndash; Remote\r\n\r\n").unwrap().subject, "Developer \u{2013} Remote");
        assert_eq!(subject("Tom &amp; Ana&#39;s &#x2014; plan"), "Tom & Ana's \u{2014} plan");
        assert_eq!(subject("R&D, AT&T; a&b=c &nothing; &"), "R&D, AT&T; a&b=c &nothing; &");
        assert_eq!(subject("invoice&#x202E;fdp&#13;&#10;Bcc: x"), "invoicefdp Bcc: x");
    }

    #[test]
    fn previews_leave_out_html_comments() {
        assert_eq!(snippet("Hello <!--[if mso]><table><td>\n<![endif]--> there"), "Hello there");
        assert_eq!(snippet("A <!--[if !mso]><!-->shown<!--<![endif]--> B"), "A shown B");
        assert_eq!(snippet("Data me@x.test <!--[if gte mso 9]>"), "Data me@x.test");
        assert_eq!(snippet("wow <!> 1 <! 2"), "wow <!> 1 <! 2");
    }

    #[test]
    fn multipart_with_inline_image_and_attachment() {
        let raw = b"From: Ana <ana@example.com>\r\nTo: me@example.com\r\nSubject: =?utf-8?q?Caf=C3=A9?=\r\nMessage-ID: <1@x>\r\nReferences: <0@x>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\nContent-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi <img src=\"cid:logo\"><script>evil()</script></p>\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <logo>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--b--\r\n--a\r\nContent-Type: application/pdf; name=\"report.pdf\"\r\nContent-Disposition: attachment; filename=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nSGVsbG8=\r\n--a--\r\n";
        let head = header_info(raw).unwrap();
        assert_eq!(head.subject, "Café");
        assert_eq!(head.rfc_id, "1@x");
        assert_eq!(head.references, ["0@x"]);
        assert_eq!(head.from, Address::new("Ana", "ana@example.com"));
        let body = parse_body(raw).unwrap();
        let html = body.html.unwrap();
        assert!(html.contains("cid:logo") && !html.contains("evil"), "{html}");
        assert_eq!(body.inline.len(), 1);
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].name, "report.pdf");
        assert_eq!(attachment_bytes(raw, body.attachments[0].index).unwrap(), b"Hello");
    }
}
