//! Secrets live in the system keyring and nowhere else.

use anyhow::{Context, Result, anyhow};
use zeroize::Zeroizing;

const SERVICE: &str = "liham-mail";
const DB_KEY: &str = "database-key";

fn entry(name: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, name)
        .map_err(|e| anyhow!("Liham keeps the key to your mail in the system keyring, and none is running. Install and unlock gnome-keyring or KWallet, then start Liham again. ({e})"))
}

/// The key that encrypts the local mail database, as 64 hex digits.
///
/// `db_exists` guards against silently minting a new key for a database that was
/// written with another one, which would make it unreadable.
pub fn database_key(db_exists: bool) -> Result<Zeroizing<String>> {
    let entry = entry(DB_KEY)?;
    match entry.get_password() {
        Ok(key) => Ok(Zeroizing::new(key)),
        Err(keyring::Error::NoEntry) if db_exists => Err(anyhow!(
            "The key for your local mail is missing from the system keyring, so the mail stored on this computer can't be opened."
        )),
        Err(keyring::Error::NoEntry) => {
            let mut raw = Zeroizing::new([0u8; 32]);
            getrandom::fill(raw.as_mut_slice()).map_err(|e| anyhow!("no randomness: {e}"))?;
            let key = Zeroizing::new(hex::encode(raw.as_slice()));
            entry.set_password(&key).context("Couldn't save the database key to the system keyring")?;
            Ok(key)
        }
        Err(e) => Err(anyhow!("Couldn't read the system keyring: {e}")),
    }
}

pub fn set_password(email: &str, password: &str) -> Result<()> {
    entry(&format!("account:{email}"))?.set_password(password).context("Couldn't save the password to the system keyring")
}

pub fn password(email: &str) -> Result<Zeroizing<String>> {
    entry(&format!("account:{email}"))?
        .get_password()
        .map(Zeroizing::new)
        .context("The password for this account isn't in the system keyring")
}

pub fn delete_password(email: &str) -> Result<()> {
    match entry(&format!("account:{email}"))?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow!("Couldn't remove the password from the system keyring: {e}")),
    }
}
