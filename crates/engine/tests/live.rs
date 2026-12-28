//! Runs the real engine against Dovecot and Mailpit on this computer.
//! See scripts/test-servers.sh. Skipped unless LIHAM_TEST_SERVERS is set.

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use liham_engine::store::Store;
use liham_engine::*;
use std::time::{Duration, Instant};

const PASSWORD: &str = "secret";

fn config(user: &str) -> AccountConfig {
    let server = |port| ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    AccountConfig {
        email: format!("{user}@site.example"),
        display_name: "Test User".into(),
        username: user.into(),
        imap: server(31143),
        smtp: server(31025),
        signature: String::new(),
    }
}

fn mail(n: usize) -> String {
    format!(
        "From: =?utf-8?q?Ren=C3=A9e?= <renee{}@site.example>\r\nTo: me@site.example\r\nSubject: =?utf-8?q?Caf=C3=A9?= {n}\r\nDate: Mon, 7 Dec 2026 {:02}:{:02}:00 +0000\r\nMessage-ID: <m{n}@site.example>\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Body number {n} zanzibar</p>\r\n",
        n % 7,
        n / 60,
        n % 60
    )
}

struct Live {
    engine: Engine,
    events: UnboundedReceiver<Event>,
    rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

impl Live {
    fn new(name: &str) -> Option<(Live, AccountConfig, AccountId)> {
        if std::env::var_os("LIHAM_TEST_SERVERS").is_none() {
            eprintln!("skipped: LIHAM_TEST_SERVERS is not set");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        // A mailbox of its own per run.
        let config = config(&format!("{name}{}", std::process::id()));
        let store = Store::open(&dir.path().join("t.db"), Some(&"ab".repeat(32))).unwrap();
        let id = store.add_account(&config).unwrap();
        let (engine, events) = Engine::with_store(store, false).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        Some((Live { engine, events, rt, _dir: dir }, config, id))
    }

    /// Wait for an event; anything else is dropped.
    fn event(&mut self, what: &str, f: impl Fn(&Event) -> bool) -> Event {
        let events = &mut self.events;
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let e = events.next().await.unwrap();
                    if f(&e) {
                        return e;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("no event: {what}"))
        })
    }

    fn until(&self, what: &str, f: impl Fn(&Store) -> bool) {
        let start = Instant::now();
        while !f(self.engine.store()) {
            assert!(start.elapsed() < Duration::from_secs(20), "never happened: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn inbox() -> View {
    View::Role(Role::Inbox, None)
}

fn on_server(rt: &tokio::runtime::Runtime, other: &mut imap::Session, folder: &str, q: &str) -> usize {
    rt.block_on(async {
        other.examine(folder).await.unwrap();
        other.uid_search(q).await.unwrap().len()
    })
}

#[test]
fn mailbox_round_trip() {
    let Some((mut live, config, id)) = Live::new("sync") else { return };
    let rt = tokio::runtime::Runtime::new().unwrap();

    // Another client fills the mailbox first.
    let (mut other, caps) = rt.block_on(imap::connect(&config, PASSWORD)).unwrap();
    assert!(caps.idle && caps.mv && caps.condstore && caps.uidplus);
    rt.block_on(async {
        for n in 0..450 {
            other.append("INBOX", None, None, mail(n)).await.unwrap();
        }
    });

    let start = Instant::now();
    live.engine.start_with(&Account { id, config: config.clone() }, Zeroizing::new(PASSWORD.into()));
    live.until("first page", |s| s.rows(&inbox(), false, 1000).unwrap().len() >= 200);
    println!("first 200 messages listed after {:?}", start.elapsed());
    live.until("older mail", |s| s.rows(&inbox(), false, 1000).unwrap().len() == 450);
    println!("all 450 listed after {:?}", start.elapsed());

    let store = live.engine.store();
    let top = store.rows(&inbox(), false, 1).unwrap().remove(0);
    assert!(top.subject.starts_with("Café ") && top.from.label() == "Renée" && top.unread, "{top:?}");
    let folders = store.folders().unwrap();
    assert!(folders.iter().any(|f| f.name == "Entwürfe"), "{folders:?}");

    // Bodies arrive on their own for recent mail and on demand for older mail.
    live.until("search in bodies", |s| s.search("zanzibar", 1000).unwrap().len() >= 300);
    let old = store.rows(&inbox(), false, 1000).unwrap().into_iter().find(|r| r.subject == "Café 3").unwrap();
    let m = store.message(old.message_id).unwrap().unwrap();
    assert!(!m.has_body);
    let t = Instant::now();
    let body = live.rt.block_on(live.engine.body(&m)).unwrap();
    println!("older message fetched in {:?}", t.elapsed());
    assert!(body.html.unwrap().contains("Body number 3 "));

    // New mail is pushed to us.
    live.event("online", |e| matches!(e, Event::Status(_, Status::Online)));
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    rt.block_on(other.append("INBOX", None, None, mail(450))).unwrap();
    let e = live.event("new mail", |e| matches!(e, Event::NewMail { .. }));
    println!("new mail noticed in {:?}", t.elapsed());
    assert!(matches!(e, Event::NewMail { count: 1, ref subject, .. } if subject == "Café 450"));

    // What another client does shows up here.
    rt.block_on(async {
        other.select("INBOX").await.unwrap();
        other.uid_store("451", "+FLAGS (\\Flagged)").await.unwrap().for_each(|_| async {}).await;
        other.uid_mv("450", "Trash").await.unwrap();
    });
    live.engine.sync_now();
    live.until("star from elsewhere", |s| s.rows(&View::Starred(None), false, 10).unwrap().len() == 1);
    live.until("removal from elsewhere", |s| s.rows(&inbox(), false, 1000).unwrap().len() == 450);

    // Undo inside the hold means the server never hears about it.
    let store = live.engine.store();
    let row = store.rows(&inbox(), false, 1).unwrap().remove(0);
    let ops = live.engine.change(&[row.message_id], Op::MoveRole(Role::Archive), true).unwrap();
    assert_eq!(store.rows(&inbox(), false, 1000).unwrap().len(), 449);
    live.engine.change(&[row.message_id], Op::Seen(true), false).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(on_server(&rt, &mut other, "INBOX", "ALL"), 450);
    assert_eq!(live.engine.undo(&ops).unwrap(), 1);
    assert_eq!(store.rows(&inbox(), false, 1000).unwrap().len(), 450);
    live.until("queue empties", |s| s.pending_ops(id).unwrap().is_empty());
    assert_eq!(on_server(&rt, &mut other, "INBOX", "SEEN"), 1);

    // Released, it happens there too, creating the folder when missing.
    let ops = live.engine.change(&[row.message_id], Op::MoveRole(Role::Archive), true).unwrap();
    live.engine.release(&ops);
    live.until("move reaches the server", |s| s.pending_ops(id).unwrap().is_empty());
    assert_eq!(on_server(&rt, &mut other, "INBOX", "ALL"), 449);
    assert_eq!(on_server(&rt, &mut other, "Archive", "ALL"), 1);
    live.until("message listed in Archive", |s| s.rows(&View::Role(Role::Archive, None), false, 10).unwrap().len() == 1);

    // Sending, with a copy in Sent.
    let draft = |to: &str| Draft {
        account_id: id,
        to: to.into(),
        bcc: "hidden@site.example".into(),
        subject: "Grüße".into(),
        body: "Hello there".into(),
        ..Default::default()
    };
    let held = live.rt.block_on(live.engine.send(draft("nobody@site.example"), 60)).unwrap();
    assert_eq!(live.engine.unsend(held).unwrap().unwrap().to, "nobody@site.example");
    let to = format!("{}-friend@site.example", config.username);
    // A long undo delay, cut short.
    let hurried = live.rt.block_on(live.engine.send(draft(&to), 60)).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!(live.engine.store().send_at(hurried).unwrap().unwrap() > now + 50);
    live.engine.hurry(hurried).unwrap();
    live.event("sent", |e| matches!(e, Event::Sent(_)));
    live.until("copy in Sent", |s| s.rows(&View::Role(Role::Sent, None), false, 10).unwrap().len() == 1);
    assert!(live.engine.store().outbox().unwrap().is_empty());
}

#[test]
fn mail_in_an_empty_inbox_is_announced() {
    let Some((mut live, config, id)) = Live::new("empty") else { return };
    live.engine.start_with(&Account { id, config: config.clone() }, Zeroizing::new(PASSWORD.into()));
    live.event("online", |e| matches!(e, Event::Status(_, Status::Online)));
    std::thread::sleep(Duration::from_millis(500));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut other, _) = rt.block_on(imap::connect(&config, PASSWORD)).unwrap();
    rt.block_on(other.append("INBOX", None, None, mail(1))).unwrap();
    let Event::NewMail { message, .. } = live.event("new mail", |e| matches!(e, Event::NewMail { count: 1, .. })) else { unreachable!() };
    assert_eq!(live.engine.store().message(message).unwrap().unwrap().subject, "Café 1");
}

#[test]
fn wrong_password_and_untrusted_certificate_are_refused() {
    let Some((mut live, mut config, id)) = Live::new("auth") else { return };
    live.engine.start_with(&Account { id, config: config.clone() }, Zeroizing::new("wrong".into()));
    live.event("sign-in failure", |e| matches!(e, Event::Status(_, Status::SignInFailed(_))));

    // Dovecot's own certificate is self-signed; no setting may accept it.
    for (port, security) in [(31993, Security::Tls), (31143, Security::StartTls)] {
        config.imap = ServerConfig { host: "localhost".into(), port, security };
        let e = live.rt.block_on(imap::connect(&config, PASSWORD)).map(|_| ()).unwrap_err();
        let e = format!("{e:#}").to_lowercase();
        assert!(e.contains("certificate"), "{e}");
    }
}
