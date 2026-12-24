//! Starting the app when the user logs in, see `macos_autostart` for macOS.
//!
//! The desktop reads a file for this, whose existence is the only state: it can
//! also be removed in the settings of the desktop.

use std::{env, fs, io, path::PathBuf};

/// Set if only the tray icon should show up at start.
const HIDDEN: &str = "LAN_MOUSE_HIDDEN";

pub fn is_hidden_start() -> bool {
    env::var_os(HIDDEN).is_some()
}

pub fn is_enabled() -> bool {
    file()
        .and_then(fs::read_to_string)
        .is_ok_and(|content| !is_disabled(&content))
}

/// Takes effect at the next login.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let file = file()?;
    if !enabled {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let program = program()?;
    let program = program
        .to_str()
        .ok_or_else(|| io::Error::other("the path of the app is not valid UTF-8"))?;
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, content(program))
}

fn absolute_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

fn home() -> io::Result<PathBuf> {
    absolute_dir("HOME").ok_or_else(|| io::Error::other("HOME is not set"))
}

fn file() -> io::Result<PathBuf> {
    let config = match absolute_dir("XDG_CONFIG_HOME") {
        Some(dir) => dir,
        None => home()?.join(".config"),
    };
    Ok(config.join(format!("autostart/{}.desktop", crate::APP_ID)))
}

fn program() -> io::Result<PathBuf> {
    let program = env::current_exe()?;
    // An AppImage runs from a temporary directory. The variables may also be
    // inherited from another one.
    let app_image = absolute_dir("APPDIR")
        .filter(|dir| program.starts_with(dir))
        .and_then(|_| absolute_dir("APPIMAGE"));
    Ok(app_image.unwrap_or(program))
}

/// Some desktops do this instead of removing the file.
fn is_disabled(content: &str) -> bool {
    content.lines().any(|line| line.trim() == "Hidden=true")
}

fn content(program: &str) -> String {
    let mut quoted = String::new();
    for c in program.chars() {
        match c {
            // escaped in the quotes, and the backslash again in the file
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Lan Mouse\n\
         Icon={}\n\
         Exec=env {HIDDEN}=1 \"{quoted}\"\n\
         Terminal=false\n",
        crate::APP_ID,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_escaped() {
        let exec = |program| {
            let content = content(program);
            let line = content.lines().find(|line| line.starts_with("Exec="));
            line.unwrap().to_owned()
        };
        assert_eq!(
            exec("/opt/lan mouse"),
            r#"Exec=env LAN_MOUSE_HIDDEN=1 "/opt/lan mouse""#
        );
        assert_eq!(
            exec(r"/a$b\c%d"),
            r#"Exec=env LAN_MOUSE_HIDDEN=1 "/a\\$b\\\\c%%d""#
        );
    }

    #[test]
    fn hidden_entry_is_disabled() {
        let content = content("/usr/bin/lan-mouse");
        assert!(!is_disabled(&content));
        assert!(is_disabled(&format!("{content}Hidden=true\n")));
    }
}
