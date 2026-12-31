//! What the interface talks to. Nothing here blocks on the network.

use crate::model::*;
use crate::store::Store;
use crate::sync::{self, Account as Worker, Action};
use crate::{autoconfig, demo, images, imap, mime, secrets, send};
use anyhow::{Context, Result, anyhow, bail};
use futures::channel::mpsc as events;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc, oneshot};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Syncing,
    Online,
    Offline(String),
    SignInFailed(String),
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Something in the store is different; read it again.
    Changed,
    Status(AccountId, Status),
    /// `message` is the newest of them.
    NewMail {
        account: AccountId,
        message: MessageId,
        count: usize,
        from: String,
        subject: String,
    },
    Sent(i64),
    SendFailed {
        outbox: i64,
        reason: String,
    },
    Problem(String),
}

pub struct Shared {
    pub store: Store,
    events: events::UnboundedSender<Event>,
    held: Mutex<HashSet<i64>>,
}

impl Shared {
    pub fn emit(&self, e: Event) {
        let _ = self.events.unbounded_send(e);
    }
    pub fn held(&self) -> HashSet<i64> {
        self.held.lock().unwrap().clone()
    }
}

struct Running {
    worker: Arc<Worker>,
    actions: mpsc::UnboundedSender<Action>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    rt: tokio::runtime::Runtime,
    running: Mutex<HashMap<AccountId, Running>>,
    demo: bool,
    _demo_dir: Option<tempfile::TempDir>,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn data_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/share")))
        .context("No home directory")?;
    let dir = base.join("liham-mail");
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

impl Engine {
    /// Opens the encrypted store and starts every account.
    pub fn open() -> Result<(Engine, events::UnboundedReceiver<Event>)> {
        let path = data_dir()?.join("mail.db");
        let key = secrets::database_key(path.exists())?;
        let (engine, rx) = Self::with_store(Store::open(&path, Some(&key))?, false)?;
        for a in engine.store().accounts()? {
            if let Err(e) = engine.start(&a) {
                engine.shared.emit(Event::Status(a.id, Status::SignInFailed(format!("{e:#}"))));
            }
        }
        Ok((engine, rx))
    }

    /// Sample mail in a temporary folder. No keyring and no network.
    pub fn demo() -> Result<(Engine, events::UnboundedReceiver<Event>)> {
        let dir = tempfile::tempdir()?;
        let (mut engine, rx) = Self::with_store(Store::open(&dir.path().join("demo.db"), None)?, true)?;
        engine._demo_dir = Some(dir);
        demo::fill(engine.store())?;
        for a in engine.store().accounts()? {
            engine.shared.emit(Event::Status(a.id, Status::Online));
        }
        Ok((engine, rx))
    }

    pub fn with_store(store: Store, demo: bool) -> Result<(Engine, events::UnboundedReceiver<Event>)> {
        let (tx, rx) = events::unbounded();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("liham-net").enable_all().build()?;
        let shared = Arc::new(Shared { store, events: tx, held: Default::default() });
        Ok((Engine { shared, rt, running: Default::default(), demo, _demo_dir: None }, rx))
    }

    pub fn store(&self) -> &Store {
        &self.shared.store
    }
    pub fn is_demo(&self) -> bool {
        self.demo
    }

    fn start(&self, a: &Account) -> Result<()> {
        self.start_with(a, secrets::password(&a.config.email)?);
        Ok(())
    }

    pub fn start_with(&self, a: &Account, password: Zeroizing<String>) {
        let worker = Arc::new(Worker {
            id: a.id,
            config: a.config.clone(),
            password,
            shared: self.shared.clone(),
            sync_all: Notify::new(),
            sync_inbox: Notify::new(),
            signed_in: tokio::sync::watch::channel(false).0,
        });
        let (actions, rx) = mpsc::unbounded_channel();
        let tasks = vec![
            self.rt.spawn(sync::sync_loop(worker.clone())),
            self.rt.spawn(sync::action_loop(worker.clone(), rx)),
            self.rt.spawn(sync::watch_loop(worker.clone())),
        ];
        self.running.lock().unwrap().insert(a.id, Running { worker, actions, tasks });
    }

    fn act(&self, account: AccountId, action: Action) -> bool {
        self.running.lock().unwrap().get(&account).is_some_and(|r| r.actions.send(action).is_ok())
    }

    /// Run on the network runtime and hand the result to any executor.
    fn spawn<T: Send + 'static>(
        &self,
        f: impl Future<Output = Result<T>> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let _ = tx.send(f.await);
        });
        async move { rx.await.map_err(|_| anyhow!("Cancelled"))? }
    }

    // ---- accounts -------------------------------------------------------

    pub fn discover(&self, email: String) -> impl Future<Output = Result<Option<autoconfig::Discovered>>> + Send + 'static {
        self.spawn(async move { autoconfig::discover(&email).await })
    }

    /// Fills in the security that was left on automatic.
    pub fn detect(&self, host: String, port: u16) -> impl Future<Output = Result<Security>> + Send + 'static {
        self.spawn(async move { crate::net::detect(&host, port).await })
    }

    /// Signs in to both servers before anything is saved.
    pub fn verify(&self, config: AccountConfig, password: Zeroizing<String>) -> impl Future<Output = Result<()>> + Send + 'static {
        self.spawn(async move { imap::check(&config, &password).await })
    }

    pub fn add_account(&self, config: AccountConfig, password: Zeroizing<String>) -> Result<AccountId> {
        if self.demo {
            bail!("This is the demo mailbox. Start Liham without --demo to add an account.");
        }
        if self.store().accounts()?.iter().any(|a| a.config.email.eq_ignore_ascii_case(&config.email)) {
            bail!("{} is already set up", config.email);
        }
        secrets::set_password(&config.email, &password)?;
        let id = self.store().add_account(&config)?;
        self.start_with(&Account { id, config }, password);
        Ok(id)
    }

    /// Save a new password after a failed sign-in and connect again.
    pub fn update_password(&self, account: &Account, password: Zeroizing<String>) -> Result<()> {
        if self.demo {
            return Ok(());
        }
        secrets::set_password(&account.config.email, &password)?;
        self.running.lock().unwrap().remove(&account.id);
        self.start_with(account, password);
        Ok(())
    }

    pub fn remove_account(&self, account: &Account) -> Result<()> {
        self.running.lock().unwrap().remove(&account.id);
        self.store().remove_account(account.id)?;
        if !self.demo {
            secrets::delete_password(&account.config.email)?;
        }
        self.shared.emit(Event::Changed);
        Ok(())
    }

    pub fn sync_now(&self) {
        for r in self.running.lock().unwrap().values() {
            r.worker.sync_all.notify_one();
        }
    }

    // ---- reading --------------------------------------------------------

    /// Makes sure the message is on this computer, then parses it.
    pub fn body(&self, m: &Message) -> impl Future<Output = Result<Body>> + Send + 'static {
        let shared = self.shared.clone();
        let (id, account) = (m.id, m.account_id);
        let wait = (!m.has_body).then(|| {
            let (tx, rx) = oneshot::channel();
            self.act(account, Action::Body(id, tx)).then_some(rx)
        });
        self.spawn(async move {
            if let Some(rx) = wait
                && shared.store.raw_body(id)?.is_none()
            {
                rx.context("This account isn't connected")?.await.context("Cancelled")??;
            }
            tokio::task::spawn_blocking(move || {
                let raw = shared.store.raw_body(id)?.context("This message isn't on this computer")?;
                mime::parse_body(&raw)
            })
            .await?
        })
    }

    /// Fetch a picture the reader agreed to load.
    pub fn image(&self, url: String, done: Box<dyn FnOnce(Option<Vec<u8>>) + Send>) {
        if self.demo {
            return done(None);
        }
        self.rt.spawn(async move { done(images::fetch(&url).await.ok()) });
    }

    pub fn attachment(&self, id: MessageId, index: usize) -> impl Future<Output = Result<Vec<u8>>> + Send + 'static {
        let shared = self.shared.clone();
        self.spawn(async move {
            tokio::task::spawn_blocking(move || {
                let raw = shared.store.raw_body(id)?.context("This message isn't on this computer")?;
                mime::attachment_bytes(&raw, index)
            })
            .await?
        })
    }

    /// Writes an attachment to the folder under a name that is free there.
    pub fn save_attachment(&self, id: MessageId, a: &Attachment, dir: PathBuf) -> impl Future<Output = Result<PathBuf>> + Send + 'static {
        let shared = self.shared.clone();
        let (index, name) = (a.index, a.name.clone());
        self.spawn(async move {
            tokio::task::spawn_blocking(move || {
                let raw = shared.store.raw_body(id)?.context("This message isn't on this computer")?;
                write_new(&dir, &mime::safe_file_name(&name), &mime::attachment_bytes(&raw, index)?)
            })
            .await?
        })
    }

    // ---- changing -------------------------------------------------------

    /// Applies at once here. `hold` keeps it from the server until `release`,
    /// which is what makes Undo certain to work.
    pub fn change(&self, ids: &[MessageId], op: Op, hold: bool) -> Result<Vec<i64>> {
        let queued = self.store().queue_op(ids, &op)?;
        if hold {
            self.shared.held.lock().unwrap().extend(&queued);
        } else {
            self.push();
        }
        self.shared.emit(Event::Changed);
        Ok(queued)
    }

    pub fn undo(&self, ops: &[i64]) -> Result<usize> {
        let n = self.store().undo_ops(ops)?;
        self.shared.held.lock().unwrap().retain(|o| !ops.contains(o));
        self.shared.emit(Event::Changed);
        Ok(n)
    }

    pub fn release(&self, ops: &[i64]) {
        self.shared.held.lock().unwrap().retain(|o| !ops.contains(o));
        self.push();
    }

    /// Called while closing: stop holding anything back. Returns whether mail
    /// is still on its way out.
    pub fn finish(&self) -> bool {
        self.shared.held.lock().unwrap().clear();
        self.push();
        let waiting = !self.demo && self.store().send_now(now()).unwrap_or(0) > 0;
        for r in self.running.lock().unwrap().values() {
            let _ = r.actions.send(Action::Send);
        }
        waiting
    }

    fn push(&self) {
        for r in self.running.lock().unwrap().values() {
            let _ = r.actions.send(Action::Push);
        }
    }

    // ---- sending --------------------------------------------------------

    /// Builds the mail and queues it for `delay` seconds from now.
    pub fn send(&self, draft: Draft, delay: i64) -> impl Future<Output = Result<i64>> + Send + 'static {
        let shared = self.shared.clone();
        let demo = self.demo;
        let actions = self.running.lock().unwrap().get(&draft.account_id).map(|r| r.actions.clone());
        self.spawn(async move {
            let after = shared.clone();
            let id = tokio::task::spawn_blocking(move || {
                let account =
                    shared.store.accounts()?.into_iter().find(|a| a.id == draft.account_id).context("Choose an account to send from")?;
                let built = send::build(&draft, &account.config)?;
                let id = shared.store.queue_send(&draft, &built.mime, &built.from, &built.recipients, now() + delay)?;
                shared.emit(Event::Changed);
                anyhow::Ok(id)
            })
            .await??;
            if let Some(a) = actions {
                let _ = a.send(Action::Send);
            }
            if demo {
                // Nobody receives it; the outbox just empties on time.
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(delay.max(0) as u64)).await;
                    if after.store.outbox().is_ok_and(|o| o.iter().any(|x| x.0 == id)) && after.store.sent(id).is_ok() {
                        after.emit(Event::Sent(id));
                    }
                });
            }
            Ok(id)
        })
    }

    /// Skip what is left of the undo delay for one mail.
    pub fn hurry(&self, id: i64) -> Result<()> {
        if self.store().hurry(id, now())? {
            if self.demo {
                self.store().sent(id)?;
                self.shared.emit(Event::Sent(id));
            }
            for r in self.running.lock().unwrap().values() {
                let _ = r.actions.send(Action::Send);
            }
        }
        Ok(())
    }

    pub fn unsend(&self, id: i64) -> Result<Option<Draft>> {
        let d = self.store().cancel_send(id)?;
        self.shared.emit(Event::Changed);
        Ok(d)
    }
}

fn write_new(dir: &std::path::Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 0..1000 {
        let path = dir.join(if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        // create_new never follows a link or replaces a file.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(data)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("Couldn't save to {}", dir.display())),
        }
    }
    bail!("Couldn't find a free name for {name}")
}
