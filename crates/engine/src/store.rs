//! Encrypted local mail store (SQLCipher + FTS5).
//!
//! Two connections: sync writes on one while the UI reads on the other, so a
//! big sync never makes the interface wait.

use crate::mime;
use crate::model::*;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row as SqlRow, params, params_from_iter, types::Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

pub struct Store {
    write: Mutex<Connection>,
    read: Mutex<Connection>,
}

/// Previews saved before HTML comments were left out.
fn redo_snippets(c: &Connection) -> Result<()> {
    if c.query_row("SELECT 1 FROM settings WHERE key='snippets' AND value='2'", [], |_| Ok(())).optional()?.is_some() {
        return Ok(());
    }
    let mut old = c.prepare("SELECT m.id,b.raw FROM messages m JOIN bodies b ON b.message_id=m.id WHERE m.snippet LIKE '%<!%'")?;
    let mut rows = old.query([])?;
    let mut new = vec![];
    while let Some(r) = rows.next()? {
        let raw: Vec<u8> = r.get(1)?;
        if let Ok(body) = mime::parse_body(&raw) {
            new.push((r.get::<_, i64>(0)?, mime::snippet(&mime::plain_text(&body))));
        }
    }
    let tx = c.unchecked_transaction()?;
    for (id, snippet) in new {
        tx.execute("UPDATE messages SET snippet=? WHERE id=?", params![snippet, id])?;
    }
    tx.execute("INSERT OR REPLACE INTO settings VALUES('snippets','2')", [])?;
    tx.commit()?;
    Ok(())
}

/// Subjects saved before HTML codes in them were decoded.
fn redo_subjects(c: &Connection) -> Result<()> {
    if c.query_row("SELECT 1 FROM settings WHERE key='subjects' AND value='2'", [], |_| Ok(())).optional()?.is_some() {
        return Ok(());
    }
    let old: Vec<(i64, String)> = c
        .prepare("SELECT id,subject FROM messages WHERE subject LIKE '%&%;%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let tx = c.unchecked_transaction()?;
    for (id, subject) in old {
        tx.execute("UPDATE messages SET subject=? WHERE id=?", params![mime::subject(&subject), id])?;
    }
    tx.execute("INSERT OR REPLACE INTO settings VALUES('subjects','2')", [])?;
    tx.commit()?;
    Ok(())
}

const SCHEMA: &str = include_str!("schema.sql");

const MSG_COLS: &str = "m.id,m.account_id,m.folder_id,m.uid,m.thread_id,m.rfc_id,m.refs,m.from_name,m.from_email,\
 m.to_json,m.cc_json,m.reply_json,m.subject,m.snippet,m.date,m.seen,m.flagged,m.size,m.has_body";

fn message(r: &SqlRow) -> rusqlite::Result<Message> {
    let json = |i: usize| -> rusqlite::Result<Vec<Address>> { Ok(serde_json::from_str(r.get_ref(i)?.as_str()?).unwrap_or_default()) };
    Ok(Message {
        id: r.get(0)?,
        account_id: r.get(1)?,
        folder_id: r.get(2)?,
        uid: r.get(3)?,
        thread_id: r.get(4)?,
        rfc_id: r.get(5)?,
        references: r.get_ref(6)?.as_str()?.split('\n').filter(|s| !s.is_empty()).map(String::from).collect(),
        from: Address::new(r.get::<_, String>(7)?, r.get::<_, String>(8)?),
        to: json(9)?,
        cc: json(10)?,
        reply_to: json(11)?,
        subject: r.get(12)?,
        snippet: r.get(13)?,
        date: r.get(14)?,
        seen: r.get(15)?,
        flagged: r.get(16)?,
        size: r.get(17)?,
        has_body: r.get(18)?,
    })
}

#[derive(Debug)]
pub struct Outgoing {
    pub id: i64,
    pub account_id: AccountId,
    pub mime: Vec<u8>,
    pub from: String,
    pub recipients: Vec<String>,
    pub send_at: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FolderState {
    pub uidvalidity: u32,
    pub modseq: u64,
    /// Every message down to UID 1 has been listed.
    pub backfilled: bool,
    pub max_uid: u32,
    pub min_uid: u32,
    pub count: i64,
}

fn open(path: &Path, key: Option<&str>) -> Result<Connection> {
    let conn = Connection::open(path)?;
    if let Some(key) = key {
        if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("The database key in the keyring is damaged");
        }
        conn.execute_batch(&format!("PRAGMA key=\"x'{key}'\";"))?;
    }
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(())).context("The local mail database can't be unlocked")?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; \
         PRAGMA cache_size=-8000; PRAGMA busy_timeout=5000; PRAGMA secure_delete=FAST; PRAGMA recursive_triggers=ON;",
    )?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(conn)
}

impl Store {
    pub fn open(path: &Path, key: Option<&str>) -> Result<Store> {
        let write = open(path, key)?;
        write.execute_batch(SCHEMA)?;
        // A crash mid-send must not lose or silently duplicate mail: leave it
        // in the outbox with an explanation and let the person decide.
        write.execute(
            "UPDATE outbox SET sending=0, error='Liham closed while this was being sent. Check Sent before you retry.' WHERE sending=1",
            [],
        )?;
        redo_snippets(&write)?;
        redo_subjects(&write)?;
        let read = open(path, key)?;
        Ok(Store { write: Mutex::new(write), read: Mutex::new(read) })
    }

    fn w(&self) -> MutexGuard<'_, Connection> {
        self.write.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn r(&self) -> MutexGuard<'_, Connection> {
        self.read.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- settings -------------------------------------------------------

    pub fn setting(&self, key: &str) -> Option<String> {
        self.r().query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional().ok().flatten()
    }
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.w().execute("INSERT OR REPLACE INTO settings VALUES(?,?)", [key, value])?;
        Ok(())
    }
    pub fn trusts_sender(&self, email: &str) -> bool {
        self.r()
            .query_row("SELECT 1 FROM trusted_senders WHERE email=?", [email.to_lowercase()], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }
    pub fn trust_sender(&self, email: &str) -> Result<()> {
        self.w().execute("INSERT OR IGNORE INTO trusted_senders VALUES(?)", [email.to_lowercase()])?;
        Ok(())
    }

    // ---- accounts and folders -------------------------------------------

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let c = self.r();
        let mut s = c.prepare_cached("SELECT id,config FROM accounts ORDER BY position,id")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|r| {
            let (id, json) = r?;
            Ok(Account { id, config: serde_json::from_str(&json)? })
        })
        .collect()
    }

    pub fn add_account(&self, config: &AccountConfig) -> Result<AccountId> {
        let c = self.w();
        c.execute("INSERT INTO accounts(config) VALUES(?)", [serde_json::to_string(config)?])?;
        Ok(c.last_insert_rowid())
    }
    pub fn update_account(&self, id: AccountId, config: &AccountConfig) -> Result<()> {
        self.w().execute("UPDATE accounts SET config=? WHERE id=?", params![serde_json::to_string(config)?, id])?;
        Ok(())
    }
    pub fn remove_account(&self, id: AccountId) -> Result<()> {
        self.w().execute("DELETE FROM accounts WHERE id=?", [id])?;
        Ok(())
    }

    /// Make the folder list match the server's.
    pub fn set_folders(&self, account: AccountId, folders: &[(String, String, Role)]) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        for (path, name, role) in folders {
            tx.execute(
                "INSERT INTO folders(account_id,path,name,role) VALUES(?,?,?,?)
                 ON CONFLICT(account_id,path) DO UPDATE SET name=excluded.name, role=excluded.role
                 WHERE name<>excluded.name OR role<>excluded.role",
                params![account, path, name, role.code()],
            )?;
        }
        let known: Vec<(i64, String)> = tx
            .prepare("SELECT id,path FROM folders WHERE account_id=?")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in known {
            if !folders.iter().any(|f| f.0 == path) {
                tx.execute("DELETE FROM folders WHERE id=?", [id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        let c = self.r();
        let mut s = c.prepare_cached(
            "SELECT f.id,f.account_id,f.path,f.name,f.role,
               (SELECT count(DISTINCT thread_id) FROM messages m WHERE m.folder_id=f.id AND m.seen=0 AND m.hidden=0)
             FROM folders f ORDER BY f.role, f.name COLLATE NOCASE",
        )?;
        let rows = s.query_map([], |r| {
            Ok(Folder {
                id: r.get(0)?,
                account_id: r.get(1)?,
                path: r.get(2)?,
                name: r.get(3)?,
                role: Role::from_code(r.get(4)?),
                unread: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn folder_with_role(&self, account: AccountId, role: Role) -> Result<Option<(FolderId, String)>> {
        Ok(self
            .r()
            .query_row(
                "SELECT id,path FROM folders WHERE account_id=? AND role=? ORDER BY id LIMIT 1",
                params![account, role.code()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
    pub fn folder_path(&self, id: FolderId) -> Result<Option<String>> {
        Ok(self.r().query_row("SELECT path FROM folders WHERE id=?", [id], |r| r.get(0)).optional()?)
    }

    pub fn folder_state(&self, id: FolderId) -> Result<FolderState> {
        Ok(self.w().query_row(
            "SELECT f.uidvalidity,f.modseq,f.backfilled,
               coalesce((SELECT max(uid) FROM messages WHERE folder_id=f.id),0),
               coalesce((SELECT min(uid) FROM messages WHERE folder_id=f.id),0),
               (SELECT count(*) FROM messages WHERE folder_id=f.id)
             FROM folders f WHERE id=?",
            [id],
            |r| {
                Ok(FolderState {
                    uidvalidity: r.get(0)?,
                    modseq: r.get::<_, i64>(1)? as u64,
                    backfilled: r.get(2)?,
                    max_uid: r.get(3)?,
                    min_uid: r.get(4)?,
                    count: r.get(5)?,
                })
            },
        )?)
    }

    /// The server renumbered this folder; nothing we hold about it is valid.
    pub fn reset_folder(&self, id: FolderId, uidvalidity: u32) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM messages WHERE folder_id=?", [id])?;
        tx.execute("UPDATE folders SET uidvalidity=?,modseq=0,backfilled=0 WHERE id=?", params![uidvalidity, id])?;
        tx.commit()?;
        Ok(())
    }
    pub fn set_modseq(&self, id: FolderId, modseq: u64) -> Result<()> {
        self.w().execute("UPDATE folders SET modseq=? WHERE id=?", params![modseq as i64, id])?;
        Ok(())
    }
    pub fn set_backfilled(&self, id: FolderId) -> Result<()> {
        self.w().execute("UPDATE folders SET backfilled=1 WHERE id=?", [id])?;
        Ok(())
    }

    // ---- writing messages -----------------------------------------------

    /// Returns the ids of rows that were not there before.
    pub fn insert_messages(&self, account: AccountId, folder: FolderId, list: &[NewMessage]) -> Result<Vec<MessageId>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut new = Vec::new();
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO messages(account_id,folder_id,uid,thread_id,rfc_id,refs,from_name,from_email,
                   to_json,cc_json,reply_json,subject,date,size,seen,flagged,answered,attachments)
                 VALUES(?,?,?,0,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?;
            let mut index = tx.prepare_cached("INSERT INTO search(rowid,subject,people,body) VALUES(?,?,?,'')")?;
            for m in list {
                let n = insert.execute(params![
                    account,
                    folder,
                    m.uid,
                    m.rfc_id,
                    m.references.join("\n"),
                    m.from.name,
                    m.from.email,
                    serde_json::to_string(&m.to)?,
                    serde_json::to_string(&m.cc)?,
                    serde_json::to_string(&m.reply_to)?,
                    m.subject,
                    m.date,
                    m.size,
                    m.seen,
                    m.flagged,
                    m.answered,
                    m.has_attachments
                ])?;
                if n == 0 {
                    continue;
                }
                let id = tx.last_insert_rowid();
                let thread = assign_thread(&tx, account, id, m)?;
                tx.execute("UPDATE messages SET thread_id=? WHERE id=?", [thread, id])?;
                index.execute(params![id, m.subject, people(m)])?;
                new.push(id);
            }
        }
        tx.commit()?;
        Ok(new)
    }

    pub fn save_body(&self, id: MessageId, raw: &[u8], snippet: &str, text: &str, has_attachments: bool) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        // The message may have been removed while it was downloading.
        let Some((subject, people)) = tx
            .query_row("SELECT subject, from_name||' '||from_email||' '||to_json||' '||cc_json FROM messages WHERE id=?", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        else {
            return Ok(());
        };
        tx.execute("INSERT OR REPLACE INTO bodies VALUES(?,?)", params![id, raw])?;
        tx.execute("UPDATE messages SET snippet=?,has_body=1,attachments=? WHERE id=?", params![snippet, has_attachments, id])?;
        let text: String = text.chars().take(100_000).collect();
        tx.execute("INSERT OR REPLACE INTO search(rowid,subject,people,body) VALUES(?,?,?,?)", params![id, subject, people, text])?;
        tx.commit()?;
        Ok(())
    }

    pub fn raw_body(&self, id: MessageId) -> Result<Option<Vec<u8>>> {
        Ok(self.r().query_row("SELECT raw FROM bodies WHERE message_id=?", [id], |r| r.get(0)).optional()?)
    }

    /// Newest messages that still need their body, small ones only.
    pub fn missing_bodies(&self, folder: FolderId, limit: usize, max_size: i64) -> Result<Vec<(MessageId, u32)>> {
        let c = self.r();
        let mut s =
            c.prepare_cached("SELECT id,uid,has_body FROM messages WHERE folder_id=? AND size<=? AND hidden=0 ORDER BY date DESC LIMIT ?")?;
        let rows =
            s.query_map(params![folder, max_size, limit as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, r.get::<_, bool>(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter(|r| !r.2).map(|r| (r.0, r.1)).collect())
    }

    /// Apply server flags: (uid, seen, flagged, answered). Messages with a
    /// change still queued keep the local value.
    pub fn apply_flags(&self, folder: FolderId, flags: &[(u32, bool, bool, bool)]) -> Result<bool> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut changed = 0;
        {
            let mut s = tx.prepare_cached(
                "UPDATE messages SET seen=?3,flagged=?4,answered=?5 WHERE folder_id=?1 AND uid=?2
                 AND (seen<>?3 OR flagged<>?4 OR answered<>?5)
                 AND NOT EXISTS(SELECT 1 FROM ops WHERE message_id=messages.id)",
            )?;
            for (uid, seen, flagged, answered) in flags {
                changed += s.execute(params![folder, uid, seen, flagged, answered])?;
            }
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    pub fn uids(&self, folder: FolderId) -> Result<Vec<u32>> {
        let c = self.w();
        let mut s = c.prepare_cached("SELECT uid FROM messages WHERE folder_id=? ORDER BY uid")?;
        let rows = s.query_map([folder], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_uids(&self, folder: FolderId, uids: &[u32]) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        for uid in uids {
            tx.execute("DELETE FROM messages WHERE folder_id=? AND uid=?", params![folder, uid])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- reading --------------------------------------------------------

    fn view_filter(view: &View) -> (String, Vec<Value>) {
        match view {
            View::Role(role, account) => {
                let mut sql = "m.folder_id IN (SELECT id FROM folders WHERE role=?".to_string();
                let mut args = vec![Value::from(role.code())];
                if let Some(a) = account {
                    sql += " AND account_id=?";
                    args.push(Value::from(*a));
                }
                (sql + ")", args)
            }
            View::Starred(account) => {
                let mut sql = "m.flagged=1 AND m.folder_id NOT IN (SELECT id FROM folders WHERE role IN (4,5))".to_string();
                let mut args = vec![];
                if let Some(a) = account {
                    sql += " AND m.account_id=?";
                    args.push(Value::from(*a));
                }
                (sql, args)
            }
            View::Folder(id) => ("m.folder_id=?".into(), vec![Value::from(*id)]),
            View::Search(_) => ("m.folder_id NOT IN (SELECT id FROM folders WHERE role IN (4,5))".into(), vec![]),
        }
    }

    /// Conversations of a view, newest first.
    pub fn rows(&self, view: &View, unread_only: bool, limit: usize) -> Result<Vec<Row>> {
        if let View::Search(q) = view {
            return self.search(q, limit);
        }
        let (filter, args) = Self::view_filter(view);
        let having = if unread_only { "HAVING sum(m.seen=0)>0" } else { "" };
        if matches!(view, View::Starred(_)) {
            return self.collect_rows(&filter, "count(*)", having, args, limit);
        }
        // Grouping a whole folder is slow when it is large. Find the newest
        // conversations through the date index and group only those.
        let newest = self.newest_threads(view, unread_only, limit)?;
        let mut args = args;
        args.push(Value::from(serde_json::to_string(&newest)?));
        self.collect_rows(&format!("{filter} AND m.thread_id IN (SELECT value FROM json_each(?))"), "count(*)", having, args, limit)
    }

    fn newest_threads(&self, view: &View, unread_only: bool, limit: usize) -> Result<Vec<i64>> {
        let c = self.r();
        let folders: Vec<i64> = match view {
            View::Folder(id) => vec![*id],
            View::Role(role, account) => c
                .prepare_cached("SELECT id FROM folders WHERE role=?1 AND (?2 IS NULL OR account_id=?2)")?
                .query_map(params![role.code(), account], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            _ => vec![],
        };
        let mut found: Vec<(i64, i64)> = Vec::new();
        let mut s = c.prepare_cached(
            "SELECT date,thread_id FROM messages INDEXED BY m_date
             WHERE folder_id=?1 AND hidden=0 AND (?2=0 OR seen=0) ORDER BY date DESC",
        )?;
        for f in folders {
            let mut seen = HashSet::new();
            let mut rows = s.query(params![f, unread_only])?;
            while seen.len() < limit
                && let Some(r) = rows.next()?
            {
                let thread: i64 = r.get(1)?;
                if seen.insert(thread) {
                    found.push((r.get(0)?, thread));
                }
            }
        }
        found.sort_unstable_by(|a, b| b.cmp(a));
        // One conversation can have mail in several of the folders.
        let mut seen = HashSet::new();
        Ok(found.into_iter().map(|x| x.1).filter(|t| seen.insert(*t)).take(limit).collect())
    }

    /// SQLite fills the bare columns from the row holding max(date), but only
    /// while that is the query's single min/max; hence sum() for the flags.
    fn collect_rows(&self, filter: &str, count: &str, having: &str, mut args: Vec<Value>, limit: usize) -> Result<Vec<Row>> {
        let sql = format!(
            "SELECT m.id,m.account_id,m.thread_id,m.from_name,m.from_email,m.to_json,m.subject,m.snippet,
                max(m.date),sum(m.seen=0)>0,sum(m.flagged)>0,sum(m.attachments)>0,{count}
             FROM messages m WHERE m.hidden=0 AND {filter} GROUP BY m.thread_id {having} ORDER BY 9 DESC, 1 DESC LIMIT ?"
        );
        args.push(Value::from(limit as i64));
        let c = self.r();
        let mut s = c.prepare_cached(&sql)?;
        let rows = s.query_map(params_from_iter(args), |r| {
            Ok(Row {
                message_id: r.get(0)?,
                account_id: r.get(1)?,
                thread_id: r.get(2)?,
                from: Address::new(r.get::<_, String>(3)?, r.get::<_, String>(4)?),
                to: serde_json::from_str(r.get_ref(5)?.as_str()?).unwrap_or_default(),
                subject: r.get(6)?,
                snippet: r.get(7)?,
                date: r.get(8)?,
                unread: r.get(9)?,
                starred: r.get(10)?,
                has_attachments: r.get(11)?,
                count: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Row>> {
        let q = SearchQuery::parse(query);
        if q.fts.is_none() && !q.has_filters() {
            return Ok(vec![]);
        }
        let mut filter = String::from("1");
        let mut args = Vec::new();
        if let Some(fts) = &q.fts {
            filter += " AND m.id IN (SELECT rowid FROM search WHERE search MATCH ?)";
            args.push(Value::from(fts.clone()));
        }
        if q.unread {
            filter += " AND m.seen=0";
        }
        if q.starred {
            filter += " AND m.flagged=1";
        }
        if q.attachment {
            filter += " AND m.attachments=1";
        }
        if let Some(t) = q.after {
            filter += " AND m.date>=?";
            args.push(Value::from(t));
        }
        if let Some(t) = q.before {
            filter += " AND m.date<?";
            args.push(Value::from(t));
        }
        match q.folder {
            Some(role) => {
                filter += " AND m.folder_id IN (SELECT id FROM folders WHERE role=?)";
                args.push(Value::from(role.code()));
            }
            None => filter += " AND m.folder_id NOT IN (SELECT id FROM folders WHERE role IN (4,5))",
        }
        self.collect_rows(&filter, "count(DISTINCT m.rfc_id)", "", args, limit)
    }

    pub fn message(&self, id: MessageId) -> Result<Option<Message>> {
        Ok(self.r().query_row(&format!("SELECT {MSG_COLS} FROM messages m WHERE id=?"), [id], message).optional()?)
    }

    pub fn message_at(&self, folder: FolderId, uid: u32) -> Result<Option<MessageId>> {
        let sql = "SELECT id FROM messages WHERE folder_id=? AND uid=?";
        Ok(self.w().query_row(sql, params![folder, uid], |r| r.get(0)).optional()?)
    }

    /// A conversation, oldest first, with copies of the same mail shown once.
    /// `prefer` is the message that was clicked: its folder wins over others.
    pub fn conversation(&self, thread: i64, prefer: MessageId) -> Result<Vec<Message>> {
        let c = self.r();
        let home: Option<(i64, i64)> = c
            .query_row("SELECT m.folder_id,f.role FROM messages m JOIN folders f ON f.id=m.folder_id WHERE m.id=?", [prefer], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let (home, role) = home.unwrap_or((0, 0));
        // Spam and Trash only show up when that is where the person is looking.
        let mut s = c.prepare_cached(&format!(
            "SELECT {MSG_COLS} FROM messages m JOIN folders f ON f.id=m.folder_id
             WHERE m.thread_id=? AND m.hidden=0 AND (f.role NOT IN (1,4,5) OR f.role=?)
             ORDER BY m.date, m.folder_id=? DESC, f.role=3, m.id"
        ))?;
        let all: Vec<Message> = s.query_map(params![thread, role, home], message)?.collect::<rusqlite::Result<_>>()?;
        let mut out: Vec<Message> = Vec::with_capacity(all.len());
        for m in all {
            match out.iter_mut().find(|o| !m.rfc_id.is_empty() && o.rfc_id == m.rfc_id) {
                Some(o) if m.folder_id == home && o.folder_id != home => *o = m,
                Some(_) => {}
                None => out.push(m),
            }
        }
        Ok(out)
    }

    /// Every visible copy of the conversations inside the view's folders.
    pub fn thread_messages(&self, view: &View, threads: &[i64]) -> Result<Vec<Message>> {
        if threads.is_empty() {
            return Ok(vec![]);
        }
        let (filter, mut args) = Self::view_filter(view);
        let marks = vec!["?"; threads.len()].join(",");
        args.extend(threads.iter().map(|t| Value::from(*t)));
        let c = self.r();
        let mut s = c.prepare(&format!("SELECT {MSG_COLS} FROM messages m WHERE m.hidden=0 AND {filter} AND m.thread_id IN ({marks})"))?;
        let rows = s.query_map(params_from_iter(args), message)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// People written to or heard from, for address completion.
    pub fn suggest(&self, prefix: &str, limit: usize) -> Result<Vec<Address>> {
        let like = format!("%{}%", prefix.replace(['%', '_'], ""));
        let c = self.r();
        let mut s = c.prepare_cached(
            "SELECT name, email, count(*) n FROM (
               SELECT from_name name, lower(from_email) email FROM messages m
                 WHERE m.id > (SELECT max(id) FROM messages) - 30000 AND (from_name LIKE ?1 OR from_email LIKE ?1)
               UNION ALL
               SELECT json_extract(j.value,'$.name'), lower(json_extract(j.value,'$.email'))
                 FROM messages m JOIN folders f ON f.id=m.folder_id AND f.role=2, json_each(m.to_json) j
                 WHERE j.value LIKE ?1)
             WHERE email NOT LIKE '%noreply%' AND email NOT LIKE '%no-reply%' AND email<>''
             GROUP BY email ORDER BY n DESC LIMIT ?2",
        )?;
        let rows = s.query_map(params![like, limit as i64], |r| Ok(Address::new(r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- changes --------------------------------------------------------

    /// Apply a change locally at once and queue it for the server. Returns the
    /// queue ids so it can be undone before it is sent.
    pub fn queue_op(&self, ids: &[MessageId], op: &Op) -> Result<Vec<i64>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let json = serde_json::to_string(op)?;
        let mut queued = Vec::new();
        for id in ids {
            let n = match op {
                Op::Seen(v) => tx.execute("UPDATE messages SET seen=?1 WHERE id=?2 AND seen<>?1", params![v, id])?,
                Op::Flagged(v) => tx.execute("UPDATE messages SET flagged=?1 WHERE id=?2 AND flagged<>?1", params![v, id])?,
                Op::MoveRole(_) | Op::MoveFolder(_) | Op::Expunge => {
                    tx.execute("UPDATE messages SET hidden=1 WHERE id=? AND hidden=0", [id])?
                }
            };
            if n > 0 {
                tx.execute("INSERT INTO ops(account_id,message_id,op) SELECT account_id,id,? FROM messages WHERE id=?", params![json, id])?;
                queued.push(tx.last_insert_rowid());
            }
        }
        tx.commit()?;
        Ok(queued)
    }

    /// Undo queued moves that have not reached the server yet.
    pub fn undo_ops(&self, ids: &[i64]) -> Result<usize> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut n = 0;
        for id in ids {
            n += tx.execute("UPDATE messages SET hidden=0 WHERE id=(SELECT message_id FROM ops WHERE id=?)", [id])?;
            tx.execute("DELETE FROM ops WHERE id=?", [id])?;
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn pending_ops(&self, account: AccountId) -> Result<Vec<(i64, Message, Op)>> {
        let c = self.w();
        let mut s = c.prepare_cached(&format!(
            "SELECT {MSG_COLS},o.id,o.op FROM ops o JOIN messages m ON m.id=o.message_id WHERE o.account_id=? ORDER BY o.id LIMIT 500"
        ))?;
        let rows = s.query_map([account], |r| Ok((r.get::<_, i64>(19)?, message(r)?, r.get::<_, String>(20)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (id, m, op) = r?;
            out.push((id, m, serde_json::from_str(&op)?));
        }
        Ok(out)
    }

    pub fn finish_op(&self, id: i64) -> Result<()> {
        self.w().execute("DELETE FROM ops WHERE id=?", [id])?;
        Ok(())
    }

    /// The server refused: count it, and after a few tries put things back.
    /// Returns true once the change was abandoned.
    pub fn fail_op(&self, id: i64) -> Result<bool> {
        let c = self.w();
        c.execute("UPDATE ops SET attempts=attempts+1 WHERE id=?", [id])?;
        let attempts: i64 = c.query_row("SELECT attempts FROM ops WHERE id=?", [id], |r| r.get(0)).optional()?.unwrap_or(9);
        if attempts < 3 {
            return Ok(false);
        }
        c.execute("UPDATE messages SET hidden=0 WHERE id=(SELECT message_id FROM ops WHERE id=?)", [id])?;
        c.execute("DELETE FROM ops WHERE id=?", [id])?;
        Ok(true)
    }

    // ---- drafts and outbox ----------------------------------------------

    pub fn save_draft(&self, draft: &Draft, now: i64) -> Result<i64> {
        let c = self.w();
        let json = serde_json::to_string(draft)?;
        if let Some(id) = draft.id {
            let n = c.execute("UPDATE drafts SET data=?,updated=?,account_id=? WHERE id=?", params![json, now, draft.account_id, id])?;
            if n > 0 {
                return Ok(id);
            }
        }
        c.execute("INSERT INTO drafts(account_id,data,updated) VALUES(?,?,?)", params![draft.account_id, json, now])?;
        Ok(c.last_insert_rowid())
    }
    pub fn delete_draft(&self, id: i64) -> Result<()> {
        self.w().execute("DELETE FROM drafts WHERE id=?", [id])?;
        Ok(())
    }
    pub fn drafts(&self) -> Result<Vec<(Draft, i64)>> {
        let c = self.r();
        let mut s = c.prepare_cached("SELECT id,data,updated FROM drafts ORDER BY updated DESC")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (id, json, at) = r?;
            let mut d: Draft = serde_json::from_str(&json)?;
            d.id = Some(id);
            out.push((d, at));
        }
        Ok(out)
    }

    /// Queue a finished mail and drop its draft in one step.
    pub fn queue_send(&self, draft: &Draft, mime: &[u8], from: &str, recipients: &[String], send_at: i64) -> Result<i64> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO outbox(account_id,draft,mime,envelope,send_at) VALUES(?,?,?,?,?)",
            params![draft.account_id, serde_json::to_string(draft)?, mime, serde_json::to_string(&(from, recipients))?, send_at],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(d) = draft.id {
            tx.execute("DELETE FROM drafts WHERE id=?", [d])?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Take a mail back out of the outbox. None once it is on its way.
    pub fn cancel_send(&self, id: i64) -> Result<Option<Draft>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let json: Option<String> = tx.query_row("SELECT draft FROM outbox WHERE id=? AND sending=0", [id], |r| r.get(0)).optional()?;
        let Some(json) = json else { return Ok(None) };
        tx.execute("DELETE FROM outbox WHERE id=?", [id])?;
        tx.commit()?;
        let mut d: Draft = serde_json::from_str(&json)?;
        d.id = None;
        Ok(Some(d))
    }

    /// Claim everything that is due, so it can't be sent twice or cancelled halfway.
    pub fn claim_due(&self, account: AccountId, now: i64) -> Result<Vec<Outgoing>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut out = Vec::new();
        {
            let mut s = tx.prepare(
                "SELECT id,account_id,mime,envelope,send_at FROM outbox
                 WHERE account_id=? AND sending=0 AND error IS NULL AND send_at<=? ORDER BY id",
            )?;
            let mut rows = s.query(params![account, now])?;
            while let Some(r) = rows.next()? {
                let env: String = r.get(3)?;
                let (from, recipients) = serde_json::from_str(&env)?;
                out.push(Outgoing { id: r.get(0)?, account_id: r.get(1)?, mime: r.get(2)?, from, recipients, send_at: r.get(4)? });
            }
        }
        for o in &out {
            tx.execute("UPDATE outbox SET sending=1 WHERE id=?", [o.id])?;
        }
        tx.commit()?;
        Ok(out)
    }
    pub fn next_send_at(&self, account: AccountId) -> Result<Option<i64>> {
        Ok(self
            .w()
            .query_row("SELECT min(send_at) FROM outbox WHERE account_id=? AND sending=0 AND error IS NULL", [account], |r| r.get(0))?)
    }
    /// Skip what is left of the undo delay. Returns how many are waiting.
    pub fn send_now(&self, now: i64) -> Result<usize> {
        Ok(self.w().execute("UPDATE outbox SET send_at=min(send_at,?) WHERE error IS NULL AND sending=0", [now])?)
    }
    /// The same for one mail. False when it can no longer be hurried.
    pub fn hurry(&self, id: i64, now: i64) -> Result<bool> {
        let sql = "UPDATE outbox SET send_at=min(send_at,?) WHERE id=? AND error IS NULL AND sending=0";
        Ok(self.w().execute(sql, [now, id])? > 0)
    }
    /// When a waiting mail goes out, in Unix seconds.
    pub fn send_at(&self, id: i64) -> Result<Option<i64>> {
        Ok(self.w().query_row("SELECT send_at FROM outbox WHERE id=?", [id], |r| r.get(0)).optional()?)
    }
    pub fn sent(&self, id: i64) -> Result<()> {
        self.w().execute("DELETE FROM outbox WHERE id=?", [id])?;
        Ok(())
    }
    /// `retry_at` for a passing problem, or an error the person has to see.
    pub fn send_failed(&self, id: i64, retry_at: Option<i64>, error: &str) -> Result<()> {
        let c = self.w();
        match retry_at {
            Some(t) => c.execute("UPDATE outbox SET sending=0,send_at=? WHERE id=?", params![t, id])?,
            None => c.execute("UPDATE outbox SET sending=0,error=? WHERE id=?", params![error, id])?,
        };
        Ok(())
    }
    /// (id, draft, error)
    pub fn outbox(&self) -> Result<Vec<(i64, Draft, Option<String>)>> {
        let c = self.r();
        let mut s = c.prepare_cached("SELECT id,draft,error FROM outbox ORDER BY id")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (id, json, err) = r?;
            out.push((id, serde_json::from_str(&json)?, err));
        }
        Ok(out)
    }
}

fn people(m: &NewMessage) -> String {
    let mut s = format!("{} {}", m.from.name, m.from.email);
    for a in m.to.iter().chain(&m.cc) {
        s.push(' ');
        s.push_str(&a.name);
        s.push(' ');
        s.push_str(&a.email);
    }
    s
}

/// Conversations follow References/In-Reply-To. When a message links several
/// existing threads they become one. `thread_refs` remembers ids that were
/// mentioned but not seen yet, because newest-first sync meets replies before
/// the mail they answer.
fn assign_thread(tx: &rusqlite::Transaction, account: AccountId, id: i64, m: &NewMessage) -> Result<i64> {
    let mut found: Vec<i64> = Vec::new();
    {
        let mut seen = tx.prepare_cached("SELECT DISTINCT thread_id FROM messages WHERE account_id=? AND rfc_id=? AND id<>?")?;
        let mut mentioned = tx.prepare_cached("SELECT thread_id FROM thread_refs WHERE account_id=? AND rfc_id=?")?;
        for r in m.references.iter().chain(std::iter::once(&m.rfc_id)).filter(|r| !r.is_empty()) {
            let mut hits: Vec<i64> = seen.query_map(params![account, r, id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            hits.extend(mentioned.query_row(params![account, r], |r| r.get::<_, i64>(0)).optional()?);
            for t in hits {
                if !found.contains(&t) {
                    found.push(t);
                }
            }
        }
    }
    let thread = found.iter().copied().min().unwrap_or(id);
    for other in found.iter().filter(|t| **t != thread) {
        tx.execute("UPDATE messages SET thread_id=? WHERE thread_id=?", [thread, *other])?;
        tx.execute("UPDATE thread_refs SET thread_id=? WHERE thread_id=?", [thread, *other])?;
    }
    let mut add = tx.prepare_cached("INSERT OR IGNORE INTO thread_refs VALUES(?,?,?)")?;
    for r in &m.references {
        add.execute(params![account, r, thread])?;
    }
    Ok(thread)
}

#[derive(Debug, Default, PartialEq)]
struct SearchQuery {
    fts: Option<String>,
    unread: bool,
    starred: bool,
    attachment: bool,
    after: Option<i64>,
    before: Option<i64>,
    folder: Option<Role>,
}

impl SearchQuery {
    fn has_filters(&self) -> bool {
        self.unread || self.starred || self.attachment || self.after.is_some() || self.before.is_some() || self.folder.is_some()
    }

    /// Gmail-style operators; everything else is a word or "a phrase".
    fn parse(input: &str) -> SearchQuery {
        let mut q = SearchQuery::default();
        let mut terms = Vec::new();
        let day = |v: &str| {
            chrono::NaiveDate::parse_from_str(&v.replace('/', "-"), "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .and_then(|d| d.and_local_timezone(chrono::Local).earliest())
                .map(|d| d.timestamp())
        };
        // Quoting every word keeps FTS syntax characters harmless.
        let quote = |v: &str| format!("\"{}\"", v.replace('"', ""));
        let searchable = |v: &str| v.chars().any(char::is_alphanumeric);
        for token in tokens(input) {
            let (key, value) = match token.split_once(':') {
                Some((k, v)) if !v.is_empty() => (k.to_lowercase(), v.trim_matches('"').to_string()),
                _ => (String::new(), token.trim_matches('"').to_string()),
            };
            match (key.as_str(), value.to_lowercase().as_str()) {
                ("is", "unread") => q.unread = true,
                ("is", "starred") => q.starred = true,
                ("has", "attachment") => q.attachment = true,
                ("after", _) if day(&value).is_some() => q.after = day(&value),
                ("before", _) if day(&value).is_some() => q.before = day(&value),
                ("in", f) => {
                    q.folder = match f {
                        "inbox" => Some(Role::Inbox),
                        "sent" => Some(Role::Sent),
                        "archive" => Some(Role::Archive),
                        "spam" => Some(Role::Spam),
                        "trash" => Some(Role::Trash),
                        _ => None,
                    }
                }
                ("from" | "to", _) if searchable(&value) => terms.push(format!("people:{}*", quote(&value))),
                ("subject", _) if searchable(&value) => terms.push(format!("subject:{}*", quote(&value))),
                _ if searchable(&token) => terms.push(format!("{}*", quote(&token))),
                _ => {}
            }
        }
        if !terms.is_empty() {
            q.fts = Some(terms.join(" AND "));
        }
        q
    }
}

fn tokens(input: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in input.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("liham-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn server() -> ServerConfig {
        ServerConfig { host: "mail.test".into(), port: 993, security: Security::Tls }
    }
    fn config() -> AccountConfig {
        AccountConfig {
            email: "me@test".into(),
            display_name: "Me".into(),
            username: "me@test".into(),
            imap: server(),
            smtp: server(),
            signature: String::new(),
        }
    }
    fn setup() -> (Dir, Store, i64, i64) {
        let dir = Dir::new();
        let s = Store::open(&dir.0.join("m.db"), Some(&"ab".repeat(32))).unwrap();
        let a = s.add_account(&config()).unwrap();
        s.set_folders(a, &[("INBOX".into(), "Inbox".into(), Role::Inbox), ("Trash".into(), "Trash".into(), Role::Trash)]).unwrap();
        let f = s.folder_with_role(a, Role::Inbox).unwrap().unwrap().0;
        (dir, s, a, f)
    }
    #[test]
    fn old_previews_are_redone_once() {
        let (dir, s, a, f) = setup();
        let id = s.insert_messages(a, f, &[msg(1, "a", &[], "Data")]).unwrap()[0];
        let raw = b"Subject: Data\r\n\r\nHello <!--[if mso]> x <![endif]--> there";
        s.save_body(id, raw, "Hello <!--[if mso]>", "Hello", false).unwrap();
        let shown = |s: &Store| s.r().query_row("SELECT snippet FROM messages WHERE id=?", [id], |r| r.get::<_, String>(0)).unwrap();
        s.set_setting("snippets", "1").unwrap();
        drop(s);
        let open = || Store::open(&dir.0.join("m.db"), Some(&"ab".repeat(32))).unwrap();
        assert_eq!(shown(&open()), "Hello there");
        assert_eq!(open().setting("snippets").as_deref(), Some("2"));
    }

    #[test]
    fn old_subjects_are_decoded_once() {
        let (dir, s, a, f) = setup();
        let id = s.insert_messages(a, f, &[msg(1, "a", &[], "Remote &ndash; &amp;lt;")]).unwrap()[0];
        s.set_setting("subjects", "1").unwrap();
        drop(s);
        for _ in 0..2 {
            let s = Store::open(&dir.0.join("m.db"), Some(&"ab".repeat(32))).unwrap();
            assert_eq!(s.message(id).unwrap().unwrap().subject, "Remote \u{2013} &lt;");
        }
    }

    fn msg(uid: u32, id: &str, refs: &[&str], subject: &str) -> NewMessage {
        NewMessage {
            uid,
            rfc_id: id.into(),
            references: refs.iter().map(|s| s.to_string()).collect(),
            from: Address::new("Ana Cruz", "ana@example.com"),
            subject: subject.into(),
            date: uid as i64 * 100,
            ..Default::default()
        }
    }

    #[test]
    fn database_is_encrypted_on_disk() {
        let (dir, s, a, f) = setup();
        s.insert_messages(a, f, &[msg(1, "a", &[], "topsecret subject")]).unwrap();
        drop(s);
        let path = dir.0.join("m.db");
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"));
        assert!(!bytes.windows(9).any(|w| w == b"topsecret"));
        assert!(Store::open(&path, Some(&"cd".repeat(32))).is_err());
        assert!(Store::open(&path, Some(&"ab".repeat(32))).is_ok());
    }

    #[test]
    fn threads_form_in_any_arrival_order() {
        let (_d, s, a, f) = setup();
        // Two replies arrive before the original that links them.
        s.insert_messages(a, f, &[msg(3, "c", &["a", "b"], "Re: x"), msg(2, "b", &["a"], "Re: x"), msg(9, "z", &[], "other")]).unwrap();
        s.insert_messages(a, f, &[msg(1, "a", &[], "x")]).unwrap();
        let rows = s.rows(&View::Folder(f), false, 50).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[1].count, rows[1].date), (3, 300));
        assert_eq!(s.message(rows[1].message_id).unwrap().unwrap().uid, 3, "row shows the newest message");
        assert_eq!(s.conversation(rows[1].thread_id, rows[1].message_id).unwrap().len(), 3);
        // Siblings whose parent we never see still belong together.
        s.insert_messages(a, f, &[msg(20, "p", &["gone"], "s"), msg(21, "q", &["gone"], "s")]).unwrap();
        assert_eq!(s.rows(&View::Folder(f), false, 50).unwrap()[0].count, 2);
    }

    #[test]
    fn search_operators_and_hostile_input() {
        let (_d, s, a, f) = setup();
        let mut m = msg(1, "a", &[], "Quarterly budget");
        m.seen = true;
        let ids = s.insert_messages(a, f, &[m, msg(2, "b", &[], "Lunch")]).unwrap();
        s.save_body(ids[1], b"raw", "sn", "caf\u{e9} at noon", true).unwrap();
        let hits = |q: &str| s.search(q, 10).unwrap().iter().map(|r| r.subject.clone()).collect::<Vec<_>>();
        assert_eq!(hits("budg"), ["Quarterly budget"]);
        assert_eq!(hits("cafe"), ["Lunch"]);
        assert_eq!(hits("from:ana is:unread"), ["Lunch"]);
        assert_eq!(hits("has:attachment"), ["Lunch"]);
        assert_eq!(hits("subject:budget"), ["Quarterly budget"]);
        for bad in ["\"", "a\" OR \"b", "*", "(", "NEAR(", "col:x", "from:-", "'; DROP TABLE messages;--", "-", "in:trash"] {
            hits(bad);
        }
        assert_eq!(hits("lunch").len(), 1);
    }

    #[test]
    fn moves_hide_at_once_and_can_be_undone() {
        let (_d, s, a, f) = setup();
        let ids = s.insert_messages(a, f, &[msg(1, "a", &[], "x")]).unwrap();
        let ops = s.queue_op(&ids, &Op::MoveRole(Role::Trash)).unwrap();
        assert!(s.rows(&View::Folder(f), false, 9).unwrap().is_empty());
        assert_eq!(s.pending_ops(a).unwrap().len(), 1);
        assert_eq!(s.undo_ops(&ops).unwrap(), 1);
        assert_eq!(s.rows(&View::Folder(f), false, 9).unwrap().len(), 1);
        assert!(s.pending_ops(a).unwrap().is_empty());
    }

    #[test]
    fn server_flags_do_not_overwrite_pending_changes() {
        let (_d, s, a, f) = setup();
        let ids = s.insert_messages(a, f, &[msg(1, "a", &[], "x")]).unwrap();
        let ops = s.queue_op(&ids, &Op::Seen(true)).unwrap();
        s.apply_flags(f, &[(1, false, false, false)]).unwrap();
        assert!(s.message(ids[0]).unwrap().unwrap().seen);
        s.finish_op(ops[0]).unwrap();
        s.apply_flags(f, &[(1, false, true, false)]).unwrap();
        let m = s.message(ids[0]).unwrap().unwrap();
        assert!(!m.seen && m.flagged);
    }

    #[test]
    fn outgoing_mail_is_claimed_once_and_can_be_cancelled_before() {
        let (_d, s, a, _) = setup();
        let mut d = Draft { account_id: a, to: "x@test".into(), ..Default::default() };
        d.id = Some(s.save_draft(&d, 1).unwrap());
        let id = s.queue_send(&d, b"m", "me@test", &["x@test".into()], 100).unwrap();
        assert!(s.drafts().unwrap().is_empty());
        assert!(s.claim_due(a, 99).unwrap().is_empty());
        assert_eq!(s.claim_due(a, 100).unwrap().len(), 1);
        assert!(s.claim_due(a, 100).unwrap().is_empty());
        assert!(s.cancel_send(id).unwrap().is_none(), "already on its way");
        s.send_failed(id, None, "refused").unwrap();
        assert_eq!(s.cancel_send(id).unwrap().unwrap().to, "x@test");
    }
}
