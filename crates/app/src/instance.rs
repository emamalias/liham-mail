//! One Liham per mailbox. Starting it again brings the running one forward,
//! or replaces it when a newer one was installed meanwhile.

use anyhow::{Context, Result};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use std::fs::{File, TryLockError};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SHOW: &[u8] = b"show";

pub enum Claim {
    /// This is the only one. Each item is someone asking for the window.
    First(UnboundedReceiver<()>),
    /// Another one is running. It was asked to show itself if `show` was set.
    Running,
}

/// `dir` is the folder with the mail, which only this user can enter.
pub fn claim(dir: &Path, show: bool) -> Result<Claim> {
    let lock = File::options().create(true).truncate(false).write(true).open(dir.join("liham.lock"))?;
    let path = dir.join("liham.sock");
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            if show {
                ask(&path).context("Liham is already running, but it doesn't answer")?;
            }
            return Ok(Claim::Running);
        }
        // Some network folders have no locks. That is no reason not to start.
        Err(TryLockError::Error(e)) => eprintln!("Couldn't check whether Liham is already running: {e}"),
    }
    // Whatever is there was left behind: the lock says nobody listens to it.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path);
    let (tx, rx) = unbounded();
    // The lock lasts as long as the file is open, so as long as we run.
    std::mem::forget(lock);
    let listener = match listener {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Starting Liham again won't bring this one forward: {e}");
            return Ok(Claim::First(rx));
        }
    };
    std::thread::spawn(move || {
        for mut caller in listener.incoming().flatten() {
            let mut said = [0; SHOW.len()];
            let _ = caller.set_read_timeout(Some(Duration::from_secs(1)));
            if caller.read_exact(&mut said).is_ok() && said == SHOW {
                let _ = tx.unbounded_send(());
            }
        }
    });
    Ok(Claim::First(rx))
}

fn ask(path: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match UnixStream::connect(path).and_then(|mut s| s.write_all(SHOW)) {
            // It may have started a moment ago and not be listening yet.
            Err(_) if tries < 40 => tries += 1,
            r => return r,
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Where this program was started from, also when that file was replaced since.
pub fn program() -> Result<PathBuf> {
    let path = std::env::current_exe()?;
    let text = path.to_str().context("The path to Liham isn't valid text")?;
    // Linux adds this when the file was replaced.
    Ok(text.strip_suffix(" (deleted)").map_or_else(|| path.clone(), PathBuf::from))
}

/// Another version is installed where this one came from.
pub fn updated() -> bool {
    program().is_ok_and(|p| replaced(Path::new("/proc/self/exe"), &p))
}

fn replaced(running: &Path, installed: &Path) -> bool {
    let (Ok(old), Ok(new)) = (running.metadata(), installed.metadata()) else { return false };
    // Installers make it executable last, so this also means it is complete.
    new.is_file() && new.mode() & 0o100 != 0 && (old.dev(), old.ino()) != (new.dev(), new.ino())
}

/// Continues as the installed version. Our lock and socket end with us.
pub fn become_installed() {
    let e = match program() {
        Ok(p) => Command::new(p).exec().into(),
        Err(e) => e,
    };
    eprintln!("Couldn't start the new version, so this one goes on: {e:#}");
    eprintln!("{}", Command::new("/proc/self/exe").exec());
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use futures::StreamExt;

    #[test]
    fn notices_a_new_version() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old"), dir.path().join("new"));
        let make = |p: &Path, mode| {
            std::fs::write(p, "x").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        make(&old, 0o755);
        assert!(!replaced(&old, &old));
        assert!(!replaced(&old, &new), "removed, not updated");
        make(&new, 0o600);
        assert!(!replaced(&old, &new), "still being copied");
        make(&new, 0o755);
        assert!(replaced(&old, &new));
    }

    #[test]
    fn the_second_one_asks_the_first_to_show_itself() {
        let dir = tempfile::tempdir().unwrap();
        // Left behind by a crash.
        drop(UnixListener::bind(dir.path().join("liham.sock")).unwrap());
        let Claim::First(mut asked) = claim(dir.path(), true).unwrap() else { panic!("nobody else runs") };
        assert!(matches!(claim(dir.path(), false).unwrap(), Claim::Running));
        assert!(asked.try_recv().is_err());
        assert!(matches!(claim(dir.path(), true).unwrap(), Claim::Running));
        assert_eq!(futures::executor::block_on(asked.next()), Some(()));
    }
}
