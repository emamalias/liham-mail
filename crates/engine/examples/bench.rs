//! How fast the encrypted store answers with a large mailbox.
//! `cargo run --release -p liham-engine --example bench -- 100000`

use liham_engine::store::Store;
use liham_engine::*;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let n = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("bench.db"), Some(&"ab".repeat(32)))?;
    let server = ServerConfig { host: "x.example".into(), port: 993, security: Security::Tls };
    let account = store.add_account(&AccountConfig {
        email: "a@x.example".into(),
        display_name: "A".into(),
        username: "a".into(),
        imap: server.clone(),
        smtp: server,
        signature: String::new(),
    })?;
    store.set_folders(account, &[("INBOX".into(), "Inbox".into(), Role::Inbox)])?;
    let t = Instant::now();
    demo::bulk(&store, account, n)?;
    println!("stored {n} messages with text in {:.1?}", t.elapsed());
    let inbox = View::Role(Role::Inbox, None);
    let first = store.rows(&inbox, false, 1)?[0].thread_id;
    let time = |name: &str, f: &dyn Fn() -> anyhow::Result<usize>| -> anyhow::Result<()> {
        let mut all: Vec<_> = (0..15)
            .map(|_| {
                let t = Instant::now();
                f().map(|r| (t.elapsed(), r))
            })
            .collect::<Result<_, _>>()?;
        all.sort();
        println!("{name:<28} median {:>8.2?}  worst {:>8.2?}  ({} results)", all[7].0, all[14].0, all[7].1);
        Ok(())
    };
    time("inbox, first 400", &|| Ok(store.rows(&inbox, false, 400)?.len()))?;
    time("inbox, unread only", &|| Ok(store.rows(&inbox, true, 400)?.len()))?;
    time("starred", &|| Ok(store.rows(&View::Starred(None), false, 400)?.len()))?;
    time("folders with unread counts", &|| Ok(store.folders()?.len()))?;
    time("search, common word", &|| Ok(store.search("invoice", 400)?.len()))?;
    time("search, two words", &|| Ok(store.search("garden 7421", 400)?.len()))?;
    time("search as you type, 'h'", &|| Ok(store.search("h", 400)?.len()))?;
    time("open conversation", &|| Ok(store.conversation(first, 0)?.len()))?;
    time("suggest recipients", &|| Ok(store.suggest("p1", 6)?.len()))?;
    Ok(())
}
