//! Keeping one account in step with its server.
//!
//! Three connections with separate jobs, so none waits for another:
//! - `sync_loop` lists folders, headers and recent bodies;
//! - `action_loop` does what the person just asked for;
//! - `watch_loop` sits in IDLE on the inbox and reports new mail.

use crate::engine::{Event, Shared, Status, now};
use crate::imap::{self, AuthError, Caps, Session, limit};
use crate::model::*;
use crate::{mime, send};
use anyhow::{Context, Result, anyhow};
use async_imap::extensions::idle::IdleResponse;
use futures::TryStreamExt;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use zeroize::Zeroizing;

const FIRST_PAGE: u32 = 200;
const BACKFILL: usize = 500;
const PREFETCH_MAX: i64 = 512 * 1024;
const FULL_SYNC_EVERY: Duration = Duration::from_secs(300);

pub enum Action {
    /// Something is waiting in the change queue.
    Push,
    /// Something is waiting in the outbox.
    Send,
    Body(MessageId, oneshot::Sender<Result<()>>),
}

pub struct Account {
    pub id: AccountId,
    pub config: AccountConfig,
    pub password: Zeroizing<String>,
    pub shared: Arc<Shared>,
    /// Wakes the sync loop: everything, or just the inbox.
    pub sync_all: Notify,
    pub sync_inbox: Notify,
    /// True once the server has let us in. The other connections wait for it,
    /// so a provider never sees several sign-ins at the same moment.
    pub signed_in: watch::Sender<bool>,
}

impl Account {
    fn emit(&self, e: Event) {
        self.shared.emit(e);
    }
    fn status(&self, s: Status) {
        self.emit(Event::Status(self.id, s));
    }
    async fn connect(&self) -> Result<(Session, Caps)> {
        imap::connect(&self.config, &self.password).await
    }
    async fn wait_signed_in(&self) {
        let _ = self.signed_in.subscribe().wait_for(|yes| *yes).await;
    }
}

fn backoff(failures: u32) -> Duration {
    Duration::from_secs((5u64 << failures.min(6)).min(300))
}

pub async fn sync_loop(a: Arc<Account>) {
    let mut failures = 0;
    let mut refused = 0;
    loop {
        a.status(Status::Syncing);
        match sync_session(&a, &mut failures, &mut refused).await {
            Ok(()) => {}
            Err(e) if e.is::<AuthError>() => {
                a.signed_in.send_replace(false);
                // Providers sometimes refuse a good password for a moment, but
                // repeating a bad one can lock an account. Try twice more, then
                // stop until the person asks again.
                refused += 1;
                if refused < 3 {
                    tokio::time::sleep(Duration::from_secs(refused * 4)).await;
                    continue;
                }
                refused = 0;
                a.status(Status::SignInFailed(e.to_string()));
                a.sync_all.notified().await;
                failures = 0;
                continue;
            }
            Err(e) => a.status(Status::Offline(format!("{e:#}"))),
        }
        failures += 1;
        tokio::select! {
            _ = tokio::time::sleep(backoff(failures)) => {}
            _ = a.sync_all.notified() => {}
        }
    }
}

async fn sync_session(a: &Account, failures: &mut u32, refused: &mut u64) -> Result<()> {
    let (mut s, caps) = a.connect().await?;
    *refused = 0;
    a.signed_in.send_replace(true);
    loop {
        let list = imap::folders(&mut s).await?;
        a.shared.store.set_folders(a.id, &list)?;
        a.emit(Event::Changed);
        let mut folders: Vec<Folder> = a.shared.store.folders()?.into_iter().filter(|f| f.account_id == a.id).collect();
        folders.sort_by_key(|f| f.role.code());
        for f in &folders {
            if let Err(e) = sync_folder(a, &mut s, caps, f).await {
                // One odd folder shouldn't stop the rest; a dead line should.
                if e.downcast_ref::<async_imap::error::Error>()
                    .is_some_and(|e| matches!(e, async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_)))
                {
                    continue;
                }
                return Err(e);
            }
        }
        *failures = 0;
        a.status(Status::Online);
        for f in &folders {
            prefetch(a, &mut s, f).await?;
        }
        // Older mail trickles in afterwards, giving way to fresh mail.
        let inbox = folders.iter().find(|f| f.role == Role::Inbox);
        'older: for f in &folders {
            while backfill(a, &mut s, f).await? {
                if let Some(i) = inbox
                    && futures::FutureExt::now_or_never(a.sync_inbox.notified()).is_some()
                {
                    sync_folder(a, &mut s, caps, i).await?;
                    prefetch(a, &mut s, i).await?;
                }
                if futures::FutureExt::now_or_never(a.sync_all.notified()).is_some() {
                    a.sync_all.notify_one();
                    break 'older;
                }
            }
        }
        // The first pass only knew the newest page.
        for f in &folders {
            prefetch(a, &mut s, f).await?;
        }
        let next = tokio::time::sleep(FULL_SYNC_EVERY);
        tokio::pin!(next);
        loop {
            tokio::select! {
                _ = &mut next => break,
                _ = a.sync_all.notified() => break,
                _ = a.sync_inbox.notified() => {
                    if let Some(i) = inbox {
                        sync_folder(a, &mut s, caps, i).await?;
                        prefetch(a, &mut s, i).await?;
                    }
                }
            }
        }
        a.status(Status::Syncing);
    }
}

async fn sync_folder(a: &Account, s: &mut Session, caps: Caps, f: &Folder) -> Result<()> {
    let store = &a.shared.store;
    let mbox = if caps.condstore { limit(s.select_condstore(&f.path)).await? } else { limit(s.select(&f.path)).await? };
    let validity = mbox.uid_validity.unwrap_or(0);
    let mut state = store.folder_state(f.id)?;
    // Whether we had seen this folder in full or in part, even if it was empty.
    let known = state.uidvalidity != 0 && state.uidvalidity == validity && (state.count > 0 || state.backfilled);
    if state.uidvalidity != validity {
        store.reset_folder(f.id, validity)?;
        state = store.folder_state(f.id)?;
    }
    if mbox.exists == 0 {
        store.delete_uids(f.id, &store.uids(f.id)?)?;
        store.set_backfilled(f.id)?;
        a.emit(Event::Changed);
        return Ok(());
    }

    // 1. New mail.
    let fresh = if state.count == 0 {
        let from = mbox.exists.saturating_sub(FIRST_PAGE - 1).max(1);
        imap::fetch_headers(s, &format!("{from}:*"), false).await?
    } else if mbox.uid_next.is_none_or(|n| n > state.max_uid + 1) {
        // "n:*" always returns the last message, even when it is older than n.
        let mut v = imap::fetch_headers(s, &format!("{}:*", state.max_uid + 1), true).await?;
        v.retain(|m| m.uid > state.max_uid);
        v
    } else {
        vec![]
    };
    if !fresh.is_empty() {
        let ids = store.insert_messages(a.id, f.id, &fresh)?;
        if state.count == 0 && ids.len() as u32 >= mbox.exists {
            store.set_backfilled(f.id)?;
        }
        a.emit(Event::Changed);
        if f.role == Role::Inbox && known {
            let unread = fresh.iter().filter(|m| !m.seen).count();
            if let Some(m) = fresh.iter().filter(|m| !m.seen).max_by_key(|m| m.uid)
                && let Some(message) = store.message_at(f.id, m.uid)?
            {
                a.emit(Event::NewMail { account: a.id, message, count: unread, from: m.from.label().into(), subject: m.subject.clone() });
            }
        }
    }

    // 2. Changes and removals among what we already had.
    if state.count > 0 {
        let modseq = mbox.highest_modseq.unwrap_or(0);
        if modseq == 0 || modseq != state.modseq {
            let (set, query) = if modseq > 0 && state.modseq > 0 {
                (format!("{}:*", state.min_uid), format!("(UID FLAGS) (CHANGEDSINCE {})", state.modseq))
            } else {
                (format!("{}:{}", state.min_uid, state.max_uid), "(UID FLAGS)".to_string())
            };
            let changed: Vec<(u32, bool, bool, bool)> = limit(async {
                s.uid_fetch(&set, &query)
                    .await?
                    .try_filter_map(|m| async move {
                        let (seen, flagged, answered) = imap::flags(m.flags());
                        Ok(m.uid.map(|u| (u, seen, flagged, answered)))
                    })
                    .try_collect::<Vec<_>>()
                    .await
            })
            .await?;
            if store.apply_flags(f.id, &changed)? {
                a.emit(Event::Changed);
            }
        }
        let after = store.folder_state(f.id)?;
        // Skip the listing when the numbers prove nothing was removed.
        if !(after.backfilled && after.count == mbox.exists as i64) {
            let on_server: HashSet<u32> = limit(s.uid_search(format!("UID {}:*", after.min_uid))).await?;
            let gone: Vec<u32> = store.uids(f.id)?.into_iter().filter(|u| !on_server.contains(u)).collect();
            if !gone.is_empty() {
                store.delete_uids(f.id, &gone)?;
                a.emit(Event::Changed);
            }
        }
    }
    if let Some(m) = mbox.highest_modseq {
        store.set_modseq(f.id, m)?;
    }
    Ok(())
}

/// Older headers, one page per call. False once the folder is complete.
async fn backfill(a: &Account, s: &mut Session, f: &Folder) -> Result<bool> {
    let store = &a.shared.store;
    let state = store.folder_state(f.id)?;
    if state.backfilled || state.count == 0 || state.min_uid <= 1 {
        return Ok(false);
    }
    limit(s.examine(&f.path)).await?;
    let mut older: Vec<u32> =
        limit(s.uid_search(format!("UID 1:{}", state.min_uid - 1))).await?.into_iter().filter(|u| *u < state.min_uid).collect();
    older.sort_unstable();
    let page = &older[older.len().saturating_sub(BACKFILL)..];
    if page.is_empty() {
        store.set_backfilled(f.id)?;
        return Ok(false);
    }
    let list = imap::fetch_headers(s, &imap::set(page), true).await?;
    if list.is_empty() {
        store.set_backfilled(f.id)?;
        return Ok(false);
    }
    store.insert_messages(a.id, f.id, &list)?;
    a.emit(Event::Changed);
    Ok(true)
}

/// Recent mail is downloaded ahead, so it opens at once, works offline and
/// can be searched.
async fn prefetch(a: &Account, s: &mut Session, f: &Folder) -> Result<()> {
    let limit_n = match f.role {
        Role::Inbox => 300,
        Role::Spam | Role::Trash => return Ok(()),
        // Gmail's All Mail repeats everything else.
        Role::Archive if a.config.is_gmail() => return Ok(()),
        _ => 100,
    };
    let missing = a.shared.store.missing_bodies(f.id, limit_n, PREFETCH_MAX)?;
    if missing.is_empty() {
        return Ok(());
    }
    limit(s.examine(&f.path)).await?;
    for chunk in missing.chunks(25) {
        let uids: Vec<u32> = chunk.iter().map(|m| m.1).collect();
        imap::fetch_bodies(s, &uids, |uid, raw| match chunk.iter().find(|m| m.1 == uid) {
            Some((id, _)) => save(a, *id, raw),
            None => Ok(()),
        })
        .await?;
        a.emit(Event::Changed);
    }
    Ok(())
}

fn save(a: &Account, id: MessageId, raw: &[u8]) -> Result<()> {
    // A message that can't be parsed is still kept, so it isn't fetched forever.
    let body = mime::parse_body(raw).unwrap_or_default();
    let text = mime::plain_text(&body);
    a.shared.store.save_body(id, raw, &mime::snippet(&text), &text, !body.attachments.is_empty())
}

pub async fn action_loop(a: Arc<Account>, mut rx: mpsc::UnboundedReceiver<Action>) {
    let mut line: Option<(Session, Caps)> = None;
    // Without a connection, still go on after a moment, so that opening a
    // message says what is wrong instead of waiting for ever.
    let _ = tokio::time::timeout(Duration::from_secs(10), a.wait_signed_in()).await;
    // Whatever was left over from last time goes first.
    let mut pushing = true;
    loop {
        if std::mem::take(&mut pushing) && a.shared.store.pending_ops(a.id).is_ok_and(|o| !o.is_empty()) {
            // Stays queued on failure and goes again later.
            let _ = with_retry(&a, &mut line, Job::Push).await;
        }
        deliver(&a, &mut line).await;
        let due = a.shared.store.next_send_at(a.id).ok().flatten().map(|t| Duration::from_secs((t - now()).max(0) as u64));
        // With nothing to do, a quiet NOOP keeps the line open for the next click.
        let wait = due.unwrap_or(Duration::MAX).min(Duration::from_secs(240)).max(Duration::from_millis(200));
        let next = tokio::select! {
            m = rx.recv() => m,
            _ = tokio::time::sleep(wait) => {
                if due.is_none() && let Some((s, _)) = &mut line && limit(s.noop()).await.is_err() {
                    line = None;
                }
                pushing = a.shared.store.pending_ops(a.id).is_ok_and(|o| !o.is_empty());
                continue;
            }
        };
        match next {
            None => return,
            Some(Action::Push) => pushing = true,
            Some(Action::Send) => {}
            Some(Action::Body(id, reply)) => {
                let result = with_retry(&a, &mut line, Job::Body(id)).await;
                let _ = reply.send(result);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Job<'a> {
    Push,
    Body(MessageId),
    /// Keep a copy of sent mail in the Sent folder.
    File(&'a [u8]),
}

async fn run(a: &Account, s: &mut Session, caps: Caps, job: Job<'_>) -> Result<()> {
    match job {
        Job::Push => push(a, s, caps).await,
        Job::Body(id) => body(a, s, id).await,
        Job::File(mime) => {
            let Some((_, path)) = a.shared.store.folder_with_role(a.id, Role::Sent)? else { return Ok(()) };
            limit(s.append(&path, Some("(\\Seen)"), None, mime)).await
        }
    }
}

/// An idle connection may have died unnoticed; reconnect once before failing.
async fn with_retry(a: &Account, line: &mut Option<(Session, Caps)>, job: Job<'_>) -> Result<()> {
    let reused = line.is_some();
    if line.is_none() {
        *line = Some(a.connect().await?);
    }
    let (s, caps) = line.as_mut().unwrap();
    match run(a, s, *caps, job).await {
        Err(e) if reused && !matches!(e.downcast_ref(), Some(async_imap::error::Error::No(_))) => {
            *line = None;
            let mut new = a.connect().await.with_context(|| e.to_string())?;
            let r = run(a, &mut new.0, new.1, job).await;
            *line = r.is_ok().then_some(new);
            r
        }
        Err(e) => {
            *line = None;
            Err(e)
        }
        ok => ok,
    }
}

async fn body(a: &Account, s: &mut Session, id: MessageId) -> Result<()> {
    let store = &a.shared.store;
    let m = store.message(id)?.context("This message was moved or deleted")?;
    let path = store.folder_path(m.folder_id)?.context("This message was moved or deleted")?;
    limit(s.examine(&path)).await?;
    let mut found = false;
    imap::fetch_bodies(s, &[m.uid], |_, raw| {
        found = true;
        save(a, id, raw)
    })
    .await?;
    if !found {
        a.sync_all.notify_one();
        return Err(anyhow!("This message was moved or deleted on the server"));
    }
    a.emit(Event::Changed);
    Ok(())
}

/// Send queued changes, grouped so a hundred archives are one command.
async fn push(a: &Account, s: &mut Session, caps: Caps) -> Result<()> {
    let store = &a.shared.store;
    let mut moved = false;
    let held = a.shared.held();
    let mut groups: Vec<(FolderId, Op, BTreeMap<u32, i64>)> = Vec::new();
    for (id, m, op) in store.pending_ops(a.id)? {
        if held.contains(&id) {
            continue;
        }
        // Only merge with the last group, to keep the order of changes.
        match groups.last_mut() {
            Some((f, o, uids)) if *f == m.folder_id && *o == op && !uids.contains_key(&m.uid) => {
                uids.insert(m.uid, id);
            }
            _ => groups.push((m.folder_id, op, BTreeMap::from([(m.uid, id)]))),
        }
    }
    for (folder, op, uids) in groups {
        let list: Vec<u32> = uids.keys().copied().collect();
        let Some(path) = store.folder_path(folder)? else { continue };
        let target = match &op {
            Op::MoveRole(r) => match store.folder_with_role(a.id, *r)? {
                Some(t) => Some(t),
                None => create_folder(a, s, *r).await?,
            },
            Op::MoveFolder(id) => store.folder_path(*id)?.map(|p| (*id, p)),
            _ => None,
        };
        let is_move = matches!(op, Op::MoveRole(_) | Op::MoveFolder(_) | Op::Expunge);
        let result = async {
            limit(s.select(&path)).await?;
            imap::apply(s, caps, &list, &op, target.as_ref().map(|t| t.1.as_str())).await
        }
        .await;
        match result {
            Ok(()) => {
                for id in uids.values() {
                    store.finish_op(*id)?;
                }
                if is_move {
                    store.delete_uids(folder, &list)?;
                    moved = true;
                }
            }
            Err(e)
                if matches!(e.downcast_ref(), Some(async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_)))
                    || (target.is_none() && matches!(op, Op::MoveRole(_) | Op::MoveFolder(_))) =>
            {
                let mut gave_up = false;
                for id in uids.values() {
                    gave_up |= store.fail_op(*id)?;
                }
                if gave_up {
                    a.emit(Event::Problem(format!("The server refused a change, so it was put back: {e}")));
                    a.emit(Event::Changed);
                }
            }
            Err(e) => return Err(e),
        }
    }
    if moved {
        a.sync_all.notify_one();
    }
    Ok(())
}

async fn create_folder(a: &Account, s: &mut Session, role: Role) -> Result<Option<(FolderId, String)>> {
    let name = match role {
        Role::Archive => "Archive",
        Role::Trash => "Trash",
        Role::Spam => "Spam",
        _ => return Ok(None),
    };
    // Some servers keep everything beneath INBOX.
    if limit(s.create(name)).await.is_err() {
        match limit(s.create(format!("INBOX.{name}"))).await {
            Err(e) if matches!(e.downcast_ref(), Some(async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_))) => {
                return Ok(None);
            }
            r => r?,
        }
    }
    let list = imap::folders(s).await?;
    a.shared.store.set_folders(a.id, &list)?;
    a.shared.store.folder_with_role(a.id, role)
}

async fn deliver(a: &Account, line: &mut Option<(Session, Caps)>) {
    let store = &a.shared.store;
    for out in store.claim_due(a.id, now()).unwrap_or_default() {
        match send::send(&a.config, &a.password, &out.from, &out.recipients, &out.mime).await {
            Ok(()) => {
                store.sent(out.id).ok();
                a.emit(Event::Sent(out.id));
                if !a.config.is_gmail() {
                    let filed = with_retry(a, line, Job::File(&out.mime)).await;
                    if filed.is_err() {
                        a.emit(Event::Problem("Your mail was sent, but a copy couldn't be saved in Sent.".into()));
                    }
                }
                a.sync_all.notify_one();
            }
            Err(send::SendError::Later(_)) => {
                store.send_failed(out.id, Some(now() + 60), "").ok();
                a.emit(Event::Problem("Can't reach the mail server. Your mail is waiting and will be sent automatically.".into()));
            }
            Err(send::SendError::Refused(why)) => {
                store.send_failed(out.id, None, &why).ok();
                a.emit(Event::SendFailed { outbox: out.id, reason: why });
            }
        }
        a.emit(Event::Changed);
    }
}

pub async fn watch_loop(a: Arc<Account>) {
    let mut failures = 0;
    loop {
        a.wait_signed_in().await;
        let r: Result<()> = async {
            let (mut s, caps) = a.connect().await?;
            limit(s.examine("INBOX")).await?;
            failures = 0;
            if !caps.idle {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    a.sync_inbox.notify_one();
                }
            }
            loop {
                let mut idle = s.idle();
                limit(idle.init()).await?;
                // Under the 29 minutes RFC 2177 allows, and short enough to
                // notice a connection that a sleeping laptop left behind.
                let (wait, _stop) = idle.wait_with_timeout(Duration::from_secs(9 * 60));
                let what = wait.await?;
                s = limit(idle.done()).await?;
                match what {
                    IdleResponse::NewData(_) => a.sync_inbox.notify_one(),
                    IdleResponse::Timeout => {}
                    IdleResponse::ManualInterrupt => return Err(anyhow!("connection closed")),
                }
            }
        }
        .await;
        let _ = r;
        failures += 1;
        tokio::time::sleep(backoff(failures)).await;
    }
}
