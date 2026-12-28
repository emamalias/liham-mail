//! The new-mail chime. Many desktops show notifications in silence, so we play
//! it ourselves through whichever player the system has.

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CHIME: &[u8] = include_bytes!("../assets/new-mail.wav");
const PLAYERS: [&str; 3] = ["pw-play", "paplay", "aplay"];

/// Several accounts can report mail at the same moment; one chime is enough.
fn due(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|l| now.duration_since(l) < Duration::from_secs(3)) {
        return false;
    }
    *last = Some(now);
    true
}

/// Returns at once.
pub fn chime() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if due(&mut LAST.lock().unwrap_or_else(|e| e.into_inner()), Instant::now()) {
        std::thread::spawn(|| {
            if let Err(e) = play() {
                eprintln!("Couldn't play the new-mail sound: {e}");
            }
        });
    }
}

fn play() -> std::io::Result<()> {
    // The players want a file; the name is unguessable and it is gone after playing.
    let file = tempfile::Builder::new().prefix("liham-").suffix(".wav").tempfile()?;
    std::fs::write(file.path(), CHIME)?;
    for player in PLAYERS {
        let done = Command::new(player).arg(file.path()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        if done.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    Err(std::io::Error::other("no working audio player (pw-play, paplay or aplay)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_burst_of_mail_chimes_once() {
        let (mut last, t) = (None, Instant::now());
        assert!(due(&mut last, t));
        assert!(!due(&mut last, t + Duration::from_secs(1)));
        assert!(due(&mut last, t + Duration::from_secs(4)));
    }
}
