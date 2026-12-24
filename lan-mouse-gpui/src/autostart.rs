//! Starting the app when the user logs in.
//!
//! The system reads a file for this, whose existence is the only state: it can
//! also be removed in the settings of the system.

use std::{env, fs, io, path::PathBuf};

/// Set if only the menu bar item or tray icon should show up at start.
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

#[cfg(target_os = "macos")]
fn file() -> io::Result<PathBuf> {
    let name = format!("Library/LaunchAgents/{}.plist", crate::APP_ID);
    Ok(home()?.join(name))
}

#[cfg(target_os = "macos")]
fn program() -> io::Result<PathBuf> {
    env::current_exe()
}

/// macOS keeps the file if the user disables it in the settings, and doesn't
/// start the app then.
#[cfg(target_os = "macos")]
fn is_disabled(_: &str) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn content(program: &str) -> String {
    let program = program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    // Without `Interactive`, macOS slows it down like a background job.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{program}</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>{HIDDEN}</key>
        <string>1</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
</dict>
</plist>
"#,
        label = crate::APP_ID,
    )
}

#[cfg(not(target_os = "macos"))]
fn file() -> io::Result<PathBuf> {
    let config = match absolute_dir("XDG_CONFIG_HOME") {
        Some(dir) => dir,
        None => home()?.join(".config"),
    };
    Ok(config.join(format!("autostart/{}.desktop", crate::APP_ID)))
}

#[cfg(not(target_os = "macos"))]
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
#[cfg(not(target_os = "macos"))]
fn is_disabled(content: &str) -> bool {
    content.lines().any(|line| line.trim() == "Hidden=true")
}

#[cfg(not(target_os = "macos"))]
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

    #[cfg(target_os = "macos")]
    #[test]
    fn path_is_escaped() {
        let content = content("/Applications/A & <B>.app/lan-mouse");
        assert!(content.contains("<string>/Applications/A &amp; &lt;B&gt;.app/lan-mouse</string>"));
    }

    #[cfg(not(target_os = "macos"))]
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

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn hidden_entry_is_disabled() {
        let content = content("/usr/bin/lan-mouse");
        assert!(!is_disabled(&content));
        assert!(is_disabled(&format!("{content}Hidden=true\n")));
    }
}
