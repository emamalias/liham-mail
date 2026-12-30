//! Starting with the desktop, through the XDG autostart folder.

use anyhow::{Context, Result};
use std::path::PathBuf;

fn file() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
        .context("No home directory")?;
    Ok(config.join("autostart/liham.desktop"))
}

pub fn set(on: bool) -> Result<()> {
    let file = file()?;
    if !on {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    let program = std::env::current_exe()?;
    let program = program.to_str().context("The path to Liham isn't valid text")?;
    // Linux adds this when the program was updated while running.
    let program = program.strip_suffix(" (deleted)").unwrap_or(program);
    std::fs::create_dir_all(file.parent().context("No autostart folder")?)?;
    std::fs::write(&file, entry(program))?;
    Ok(())
}

fn entry(program: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Liham\nComment=Tell me about new mail\nExec={} --background\nIcon=liham\nTerminal=false\n",
        quote(program)
    )
}

/// The Exec key has its own quoting, inside the escapes of a desktop file.
fn quote(program: &str) -> String {
    let program = program.replace('%', "%%");
    if program.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+%".contains(c)) {
        return program;
    }
    let mut quoted = String::new();
    for c in program.chars() {
        if "\"`$\\".contains(c) {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    format!("\"{}\"", quoted.replace('\\', "\\\\"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn paths_are_quoted_when_they_need_it() {
        assert_eq!(quote("/usr/bin/liham"), "/usr/bin/liham");
        assert_eq!(quote("/home/me/my apps/100%/liham"), "\"/home/me/my apps/100%%/liham\"");
        assert_eq!(quote("/a$b/liham"), r#""/a\\$b/liham""#);
        assert!(entry("/usr/bin/liham").contains("\nExec=/usr/bin/liham --background\n"));
    }
}
