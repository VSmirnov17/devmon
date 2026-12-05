//! Запуск при входе в систему через файл в ~/Library/LaunchAgents.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const LABEL: &str = "local.devmon";

/// Путь к программе, если она запущена из devmon.app. Сборку из target в автозапуск не ставим:
/// её легко удалит `cargo clean`.
pub fn app_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent()?
        .ends_with("devmon.app/Contents/MacOS")
        .then_some(exe)
}

/// Включён ли автозапуск именно этой копии программы.
pub fn is_enabled() -> bool {
    let (Some(exe), Some(file)) = (app_exe(), agent_file()) else {
        return false;
    };
    std::fs::read_to_string(file).is_ok_and(|text| text == plist(&exe))
}

/// Действует со следующего входа: launchd читает файл сам, вторую копию сейчас не запускаем.
pub fn set(on: bool) -> Result<(), String> {
    let file = agent_file().ok_or("не удалось определить домашнюю папку")?;
    let result = if on {
        let exe = app_exe().ok_or(
            "автозапуск работает только у devmon.app, соберите его: ./bundle.sh --install",
        )?;
        file.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, plist(&exe)))
    } else {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    result.map_err(|e| format!("{}: {e}", file.display()))
}

fn agent_file() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

fn plist(exe: &Path) -> String {
    let exe = exe
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>{exe}</string><string>ui</string><string>--hidden</string></array>
    <key>RunAtLoad</key><true/>
    <key>LimitLoadToSessionType</key><string>Aqua</string>
    <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_is_valid_for_any_path() {
        let file = std::env::temp_dir().join(format!("devmon-{}.plist", std::process::id()));
        std::fs::write(&file, plist(Path::new("/A & B <x>/devmon"))).unwrap();
        let out = std::process::Command::new("plutil")
            .args(["-extract", "ProgramArguments.0", "raw"])
            .arg(&file)
            .output()
            .unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "/A & B <x>/devmon"
        );
    }
}
