//! Fictional mail for trying the app without an account.

use crate::engine::now;
use crate::mime;
use crate::model::*;
use crate::store::Store;
use anyhow::Result;

struct Mail {
    folder: Role,
    from: (&'static str, &'static str),
    subject: &'static str,
    minutes: i64,
    unread: bool,
    star: bool,
    reply_to: Option<&'static str>,
    id: &'static str,
    html: Option<&'static str>,
    text: &'static str,
    file: Option<(&'static str, &'static str)>,
}

const ME: (&str, &str) = ("Mira Santos", "mira@northwind.example");

const HOUR: i64 = 60;
const DAY: i64 = 24 * HOUR;

pub fn fill(store: &Store) -> Result<()> {
    let server = |h: &str, p| ServerConfig { host: h.into(), port: p, security: Security::Tls };
    let mut accounts = Vec::new();
    for (name, email) in [("Mira Santos", "mira@northwind.example"), ("Mira", "mira.santos@home.example")] {
        accounts.push(store.add_account(&AccountConfig {
            email: email.into(),
            display_name: name.into(),
            username: email.into(),
            imap: server("imap.example", 993),
            smtp: server("smtp.example", 465),
            signature: String::new(),
        })?);
    }
    for a in &accounts {
        let mut folders = vec![
            ("INBOX".to_string(), "Inbox".to_string(), Role::Inbox),
            ("Drafts".into(), "Drafts".into(), Role::Drafts),
            ("Sent".into(), "Sent".into(), Role::Sent),
            ("Archive".into(), "Archive".into(), Role::Archive),
            ("Spam".into(), "Spam".into(), Role::Spam),
            ("Trash".into(), "Trash".into(), Role::Trash),
        ];
        if *a == accounts[0] {
            folders.push(("Clients".into(), "Clients".into(), Role::Other));
            folders.push(("Receipts".into(), "Receipts".into(), Role::Other));
        }
        store.set_folders(*a, &folders)?;
    }
    let work: Vec<Mail> = include!("demo_mail.rs");
    for (i, m) in work.iter().enumerate() {
        add(store, accounts[0], i as u32 + 1, m)?;
    }
    for (i, m) in home().iter().enumerate() {
        add(store, accounts[1], i as u32 + 1, m)?;
    }
    // For measuring: LIHAM_DEMO_SIZE=100000 adds that many messages.
    if let Some(n) = std::env::var("LIHAM_DEMO_SIZE").ok().and_then(|s| s.parse().ok()) {
        bulk(store, accounts[0], n)?;
    }
    Ok(())
}

/// Many plain messages in the inbox, about 4 per conversation.
pub fn bulk(store: &Store, account: AccountId, count: u32) -> Result<()> {
    let Some((inbox, _)) = store.folder_with_role(account, Role::Inbox)? else { return Ok(()) };
    let words =
        ["invoice", "schedule", "harbour", "proposal", "garden", "ticket", "meeting", "draft", "photo", "contract", "review", "travel"];
    let word = |i: u32, k: u32| words[(i.wrapping_mul(2_654_435_761).rotate_left(k * 5) % words.len() as u32) as usize];
    let list: Vec<u32> = (0..count).collect();
    for part in list.chunks(2000) {
        let heads: Vec<NewMessage> = part
            .iter()
            .map(|&i| NewMessage {
                uid: 1000 + i,
                rfc_id: format!("bulk{i}@demo.example"),
                references: if i % 4 == 0 { vec![] } else { vec![format!("bulk{}@demo.example", i - i % 4)] },
                from: Address::new(format!("{} {}", word(i, 1), word(i / 4, 2)), format!("p{}@demo.example", i % 700)),
                to: vec![Address::new(ME.0, ME.1)],
                subject: format!("{} {} {}", word(i / 4, 1), word(i / 4, 2), i / 4),
                date: now() - 7200 - (count - i) as i64 * 600,
                size: 900,
                seen: i % 9 != 0,
                ..Default::default()
            })
            .collect();
        for (id, i) in store.insert_messages(account, inbox, &heads)?.into_iter().zip(part) {
            let text =
                format!("Hello, about the {} and the {}. Number {i}.\n{}", word(*i, 3), word(*i, 4), "More text follows here. ".repeat(12));
            store.save_body(id, format!("Subject: x\r\n\r\n{text}").as_bytes(), &mime::snippet(&text), &text, false)?;
        }
    }
    Ok(())
}

fn home() -> Vec<Mail> {
    let base = |from, subject, minutes, unread, id, text| Mail {
        folder: Role::Inbox,
        from,
        subject,
        minutes,
        unread,
        star: false,
        reply_to: None,
        id,
        html: None,
        text,
        file: None,
    };
    vec![
        base(
            ("Jonas Lindqvist", "jonas@home.example"),
            "Saturday hike",
            95,
            true,
            "h1",
            "Weather looks good for Saturday. Shall we take the ridge trail and be back before dinner?\n\nI can drive. Pick you up at eight?\n\nJonas",
        ),
        base(
            ("City Library", "notices@library.example"),
            "Two holds are ready for pickup",
            DAY + 200,
            false,
            "h2",
            "Your reserved items are waiting at the Riverside branch until Friday.\n\n- The Overstory, Richard Powers\n- A Pattern Language, Christopher Alexander",
        ),
    ]
}

fn add(store: &Store, account: AccountId, uid: u32, m: &Mail) -> Result<()> {
    let Some((folder, _)) = store.folder_with_role(account, m.folder)? else { return Ok(()) };
    let date = now() - m.minutes * 60;
    let when = chrono::DateTime::from_timestamp(date, 0).unwrap_or_default().to_rfc2822();
    let to = if m.from.1 == ME.1 { ("Lena Hofer", "lena@studiohofer.example") } else { ME };
    let mut raw = format!(
        "From: \"{}\" <{}>\r\nTo: \"{}\" <{}>\r\nSubject: {}\r\nDate: {when}\r\nMessage-ID: <{}@demo.example>\r\n",
        m.from.0, m.from.1, to.0, to.1, m.subject, m.id
    );
    if let Some(r) = m.reply_to {
        raw += &format!("In-Reply-To: <{r}@demo.example>\r\nReferences: <{r}@demo.example>\r\n");
    }
    raw += "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=mix\r\n\r\n--mix\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n";
    raw += &format!("--alt\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n", m.text);
    if let Some(h) = m.html {
        raw += &format!("--alt\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{h}\r\n");
    }
    raw += "--alt--\r\n";
    if let Some((name, kind)) = m.file {
        raw += &format!("--mix\r\nContent-Type: {kind}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\n");
        raw += &"Demo attachment. ".repeat(9000);
        raw += "\r\n";
    }
    raw += "--mix--\r\n";
    let mut head = mime::header_info(raw.as_bytes()).unwrap_or_default();
    head.uid = uid;
    head.size = raw.len() as i64;
    head.seen = !m.unread;
    head.flagged = m.star;
    for id in store.insert_messages(account, folder, &[head])? {
        let body = mime::parse_body(raw.as_bytes())?;
        let text = mime::plain_text(&body);
        store.save_body(id, raw.as_bytes(), &mime::snippet(&text), &text, !body.attachments.is_empty())?;
    }
    Ok(())
}
