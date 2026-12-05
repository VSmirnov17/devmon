//! Одна копия окна и иконки на пользователя, откуда бы её ни запустили.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

pub fn socket() -> Result<PathBuf, String> {
    // Не $TMPDIR: у терминала и launchd он может отличаться.
    let home = std::env::home_dir().ok_or("не удалось определить домашнюю папку")?;
    Ok(home.join("Library/Caches/local.devmon.sock"))
}

/// Занимает место единственной копии. `None`: копия уже работает, при `show` она покажет окно.
pub fn claim(path: &Path, show: bool) -> std::io::Result<Option<UnixListener>> {
    if let Ok(mut first) = UnixStream::connect(path) {
        if show {
            first.write_all(b"s")?;
        }
        return Ok(None);
    }
    // Никто не отвечает: файл остался от завершившейся копии.
    // shortcut: два запуска в одно мгновение пройдут оба, понадобится строгость — взять flock.
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    UnixListener::bind(path).map(Some)
}

/// Вызывает `show` на каждую просьбу показать окно.
pub fn serve(listener: &UnixListener, show: impl Fn()) {
    for stream in listener.incoming().flatten() {
        if matches!((&stream).read(&mut [0]), Ok(1)) {
            show();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_copy_wakes_first() {
        let path = std::env::temp_dir().join(format!("devmon-{}.sock", std::process::id()));
        let first = claim(&path, true).unwrap().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(claim(&path, false).unwrap().is_none());
        assert!(claim(&path, true).unwrap().is_none());
        std::thread::spawn(move || serve(&first, || tx.send(()).unwrap()));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        // Скрытый запуск окно не показывает.
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err()
        );
        std::fs::remove_file(&path).unwrap();

        // Файл от завершившейся копии не мешает запуску.
        drop(UnixListener::bind(&path).unwrap());
        assert!(claim(&path, true).unwrap().is_some());
        std::fs::remove_file(&path).unwrap();
    }
}
