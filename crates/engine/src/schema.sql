CREATE TABLE IF NOT EXISTS accounts(
  id INTEGER PRIMARY KEY, config TEXT NOT NULL, position INTEGER NOT NULL DEFAULT 0);

CREATE TABLE IF NOT EXISTS folders(
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  path TEXT NOT NULL, name TEXT NOT NULL, role INTEGER NOT NULL,
  uidvalidity INTEGER NOT NULL DEFAULT 0,
  modseq INTEGER NOT NULL DEFAULT 0,
  backfilled INTEGER NOT NULL DEFAULT 0,
  UNIQUE(account_id, path));

CREATE TABLE IF NOT EXISTS messages(
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  uid INTEGER NOT NULL,
  thread_id INTEGER NOT NULL,
  rfc_id TEXT NOT NULL, refs TEXT NOT NULL,
  from_name TEXT NOT NULL, from_email TEXT NOT NULL,
  to_json TEXT NOT NULL, cc_json TEXT NOT NULL, reply_json TEXT NOT NULL,
  subject TEXT NOT NULL, snippet TEXT NOT NULL DEFAULT '',
  date INTEGER NOT NULL, size INTEGER NOT NULL,
  seen INTEGER NOT NULL, flagged INTEGER NOT NULL, answered INTEGER NOT NULL,
  attachments INTEGER NOT NULL DEFAULT 0,
  has_body INTEGER NOT NULL DEFAULT 0,
  -- Moved or deleted here, but the server has not confirmed it yet.
  hidden INTEGER NOT NULL DEFAULT 0,
  UNIQUE(folder_id, uid));
CREATE INDEX IF NOT EXISTS m_list ON messages(folder_id, hidden, thread_id, date);
CREATE INDEX IF NOT EXISTS m_date ON messages(folder_id, hidden, date, thread_id, seen);
CREATE INDEX IF NOT EXISTS m_unread ON messages(folder_id, seen, hidden, thread_id);
CREATE INDEX IF NOT EXISTS m_thread ON messages(thread_id, date);
CREATE INDEX IF NOT EXISTS m_rfc ON messages(account_id, rfc_id);
CREATE INDEX IF NOT EXISTS m_star ON messages(flagged, date) WHERE flagged=1;

-- Message ids that were mentioned in References, whether or not we have them.
CREATE TABLE IF NOT EXISTS thread_refs(
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  rfc_id TEXT NOT NULL, thread_id INTEGER NOT NULL,
  PRIMARY KEY(account_id, rfc_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tr_thread ON thread_refs(thread_id);

CREATE TABLE IF NOT EXISTS bodies(
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, raw BLOB NOT NULL);

CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
  subject, people, body, content='', contentless_delete=1,
  tokenize='unicode61 remove_diacritics 2', prefix='2 3');
CREATE TRIGGER IF NOT EXISTS m_gone AFTER DELETE ON messages BEGIN
  DELETE FROM search WHERE rowid=old.id;
END;

-- Changes made here that still have to reach the server.
CREATE TABLE IF NOT EXISTS ops(
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  op TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0);

CREATE TABLE IF NOT EXISTS drafts(
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  data TEXT NOT NULL, updated INTEGER NOT NULL);

CREATE TABLE IF NOT EXISTS outbox(
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  draft TEXT NOT NULL, mime BLOB NOT NULL, envelope TEXT NOT NULL,
  send_at INTEGER NOT NULL, sending INTEGER NOT NULL DEFAULT 0, error TEXT);

CREATE TABLE IF NOT EXISTS trusted_senders(email TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
PRAGMA user_version=1;
