use serde::{Deserialize, Serialize};

pub type AccountId = i64;
pub type FolderId = i64;
pub type MessageId = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Security {
    /// TLS from the first byte.
    Tls,
    /// Plain greeting, then a mandatory upgrade. We never continue without it.
    StartTls,
    /// No encryption. Only ever used when the person picks it, or for a
    /// bridge on this computer.
    #[serde(alias = "LoopbackPlain")]
    Plain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub email: String,
    pub display_name: String,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    #[serde(default)]
    pub signature: String,
}

impl AccountConfig {
    /// Gmail files a copy of everything sent over SMTP by itself.
    pub fn is_gmail(&self) -> bool {
        self.imap.host.ends_with("gmail.com") || self.imap.host.ends_with("googlemail.com")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub config: AccountConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Spam,
    Trash,
    Other,
}

impl Role {
    pub const fn code(self) -> i64 {
        match self {
            Role::Inbox => 0,
            Role::Drafts => 1,
            Role::Sent => 2,
            Role::Archive => 3,
            Role::Spam => 4,
            Role::Trash => 5,
            Role::Other => 9,
        }
    }
    pub fn from_code(code: i64) -> Role {
        match code {
            0 => Role::Inbox,
            1 => Role::Drafts,
            2 => Role::Sent,
            3 => Role::Archive,
            4 => Role::Spam,
            5 => Role::Trash,
            _ => Role::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub id: FolderId,
    pub account_id: AccountId,
    /// Exact server-side name, still in the server's encoding.
    pub path: String,
    /// Readable leaf name.
    pub name: String,
    pub role: Role,
    pub unread: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: String,
    pub email: String,
}

impl Address {
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Self {
        Self { name: name.into(), email: email.into() }
    }
    /// The name if there is one, else the address.
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { &self.email } else { &self.name }
    }
    pub fn full(&self) -> String {
        if self.name.trim().is_empty() { self.email.clone() } else { format!("{} <{}>", self.name, self.email) }
    }
}

/// What the message list draws. One row per conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Newest message of the conversation inside the current view.
    pub message_id: MessageId,
    pub account_id: AccountId,
    pub thread_id: i64,
    pub from: Address,
    /// Shown instead of the sender in Sent and Drafts.
    pub to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub date: i64,
    pub unread: bool,
    pub starred: bool,
    pub has_attachments: bool,
    pub count: i64,
}

/// Header-level information for a message that was just seen on the server.
#[derive(Clone, Debug, Default)]
pub struct NewMessage {
    pub uid: u32,
    pub rfc_id: String,
    pub references: Vec<String>,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub size: i64,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub account_id: AccountId,
    pub folder_id: FolderId,
    pub uid: u32,
    pub thread_id: i64,
    pub rfc_id: String,
    pub references: Vec<String>,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub size: i64,
    pub has_body: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// Index into the message's attachment parts.
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

/// A parsed message ready for display. `html` is already sanitised.
#[derive(Clone, Debug, Default)]
pub struct Body {
    pub html: Option<String>,
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// Inline `cid:` images, by content id.
    pub inline: Vec<(String, Vec<u8>)>,
    /// The message refers to images on the internet.
    pub remote_images: bool,
    pub unsubscribe: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum View {
    /// One role across every account, or a single one.
    Role(Role, Option<AccountId>),
    Starred(Option<AccountId>),
    Folder(FolderId),
    Search(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default)]
    pub id: Option<i64>,
    pub account_id: AccountId,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Paths of files to attach, read when the message is queued.
    pub attachments: Vec<std::path::PathBuf>,
}

impl Draft {
    pub fn is_blank(&self) -> bool {
        self.to.trim().is_empty()
            && self.cc.trim().is_empty()
            && self.bcc.trim().is_empty()
            && self.subject.trim().is_empty()
            && self.body.trim().is_empty()
            && self.attachments.is_empty()
    }
}

/// A change made in the UI that still has to reach the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Seen(bool),
    Flagged(bool),
    /// Move to the account's folder with this role.
    MoveRole(Role),
    MoveFolder(FolderId),
    /// Delete for good; only offered inside Trash.
    Expunge,
}
