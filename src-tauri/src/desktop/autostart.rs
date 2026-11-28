// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! "Start at login" (StartupRegistration.cs): an XDG autostart entry, `$XDG_CONFIG_HOME/autostart/linpods.desktop`,
//! that runs this executable with `--startup`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const FILE: &str = "autostart/linpods.desktop";

/// True while the entry exists and starts this executable.
pub fn is_enabled() -> bool {
    match (entry_path(), std::env::current_exe()) {
        (Some(path), Ok(exe)) => enabled_in(&path, &exe),
        _ => false,
    }
}

/// Writes or removes the entry.
pub fn set(enabled: bool) -> io::Result<()> {
    let path = entry_path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "neither XDG_CONFIG_HOME nor HOME is set",
        )
    })?;
    set_in(&path, &std::env::current_exe()?, enabled)
}

fn entry_path() -> Option<PathBuf> {
    config_home(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
    .map(|dir| dir.join(FILE))
}

/// XDG base directory spec: a relative XDG_CONFIG_HOME is invalid and ignored.
fn config_home(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    xdg.map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))
}

fn enabled_in(path: &Path, exe: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| text.contains(&exec_line(exe)))
}

fn set_in(path: &Path, exe: &Path, enabled: bool) -> io::Result<()> {
    if !enabled {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=linpods\nComment=AirPods for Linux\nIcon={}\n{}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
            super::APP_ID,
            exec_line(exe)
        ),
    )
}

/// Desktop entry spec: the quoted argument escapes `"` `` ` `` `$` `\`, the string escape doubles `\` again, and `%`
/// becomes `%%` for the field-code rule.
fn exec_line(exe: &Path) -> String {
    let mut quoted = String::new();
    for c in exe.to_string_lossy().chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    format!("Exec=\"{quoted}\" --startup")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_home_follows_xdg() {
        let home = Some(OsString::from("/home/u"));
        assert_eq!(
            config_home(Some("/x/cfg".into()), home.clone()),
            Some(PathBuf::from("/x/cfg"))
        );
        assert_eq!(
            config_home(Some("rel".into()), home.clone()),
            Some(PathBuf::from("/home/u/.config"))
        );
        assert_eq!(
            config_home(None, home),
            Some(PathBuf::from("/home/u/.config"))
        );
        assert_eq!(config_home(None, None), None);
    }

    #[test]
    fn exec_line_quotes_reserved_characters() {
        assert_eq!(
            exec_line(Path::new("/opt/lin pods/linpods")),
            "Exec=\"/opt/lin pods/linpods\" --startup"
        );
        assert_eq!(
            exec_line(Path::new("/a$b%c")),
            r#"Exec="/a\\$b%%c" --startup"#
        );
    }

    #[test]
    fn set_creates_and_removes_the_entry() {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let config =
            Cleanup(std::env::temp_dir().join(format!("linpods-autostart-{}", std::process::id())));
        let path = config_home(Some(config.0.clone().into()), None).map(|dir| dir.join(FILE));
        let path = path.expect("absolute XDG_CONFIG_HOME");
        let exe = Path::new("/usr/bin/linpods");
        assert!(!enabled_in(&path, exe));
        set_in(&path, exe, true).expect("write entry");
        let text = std::fs::read_to_string(&path).expect("read entry");
        assert!(
            text.starts_with("[Desktop Entry]\n")
                && text.contains("Exec=\"/usr/bin/linpods\" --startup\n")
        );
        assert!(enabled_in(&path, exe));
        assert!(!enabled_in(&path, Path::new("/elsewhere/linpods")));
        set_in(&path, exe, false).expect("remove entry");
        assert!(!path.exists());
        set_in(&path, exe, false).expect("removing twice is fine");
    }
}
