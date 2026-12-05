//! Остановка dev-серверов проекта.

use std::time::{Duration, Instant};

use crate::scan::{Proc, Snapshot, collect};

const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// SIGTERM: программа сама закрывает файлы и соединения, но может и не послушаться.
    Ask,
    /// SIGKILL: только после отказа на `Ask` и отдельного подтверждения.
    Force,
}

pub struct Target {
    pub pid: u32,
    pub proc: Proc,
}

/// Проект по пути (`~/a/b`, `/Users/me/a/b`) или по имени последней папки.
pub fn find_project(snap: &Snapshot, query: &str) -> Result<String, String> {
    let query = query.trim_end_matches('/');
    let query = crate::scan::short(query.as_ref(), &snap.home);
    let mut names: Vec<&String> = snap
        .groups
        .values()
        .filter(|n| n.starts_with("~/"))
        .collect();
    names.sort();
    names.dedup();
    if names.contains(&&query) {
        return Ok(query);
    }
    names.retain(|n| n.rsplit('/').next() == Some(query.as_str()));
    match names[..] {
        [] => Err(format!("у проекта «{query}» нет запущенных процессов")),
        [one] => Ok(one.clone()),
        _ => {
            let list: Vec<_> = names.iter().map(|n| n.as_str()).collect();
            Err(format!(
                "подходит несколько проектов, укажите путь: {}",
                list.join(", ")
            ))
        }
    }
}

/// Dev-серверы проекта с потомками, родители раньше детей. ИИ-сессии со всем, что они
/// запустили, процессы редакторов и предки самого devmon сюда не попадают.
pub fn targets(snap: &Snapshot, project: &str, own_parent: u32) -> Vec<Target> {
    let own = snap.lineage(own_parent);
    let is_root = |pid: &u32| {
        let p = &snap.procs[pid];
        let from_shell = snap.procs.get(&p.ppid).is_some_and(Proc::is_shell);
        p.is_runtime() && (snap.is_orphan(*pid) || from_shell)
    };
    let mut found: Vec<(usize, u32)> = snap
        .groups
        .iter()
        .filter(|(pid, name)| *name == project && !own.contains(pid))
        .filter_map(|(pid, _)| {
            let line = snap.lineage(*pid);
            let agent = line.iter().any(|p| snap.procs[p].is_agent());
            (!agent && line.iter().any(is_root)).then_some((line.len(), *pid))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(_, pid)| Target {
            pid,
            proc: snap.procs[&pid].clone(),
        })
        .collect()
}

/// Посылает сигнал и ждёт завершения. Возвращает тех, кто не завершился.
pub fn terminate(targets: Vec<Target>, how: How) -> Result<Vec<Target>, String> {
    let signal = match how {
        How::Ask => libc::SIGTERM,
        How::Force => libc::SIGKILL,
    };
    // Пока пользователь думал, PID мог достаться другому процессу, поэтому сверяемся заново.
    let mut left = still_running(targets)?;
    for t in &left {
        // SAFETY: kill не работает с памятью. Ошибку не проверяем: живых покажет ожидание ниже.
        unsafe { libc::kill(t.pid as libc::pid_t, signal) };
    }
    let deadline = Instant::now() + WAIT;
    while !left.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        left = still_running(left)?;
    }
    Ok(left)
}

pub fn pids(targets: &[Target]) -> String {
    let list: Vec<_> = targets.iter().map(|t| t.pid.to_string()).collect();
    list.join(", ")
}

fn still_running(mut targets: Vec<Target>) -> Result<Vec<Target>, String> {
    let now = collect()?;
    targets.retain(|t| {
        now.get(&t.pid)
            .is_some_and(|p| p.started == t.proc.started && p.label == t.proc.label)
    });
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::path::Path;

    use super::*;
    use crate::scan::tests::{Home, proc};

    #[test]
    fn stops_only_dev_servers() {
        let home = Home::new("stop");
        let app = home.0.join("work/app");
        let root = Path::new("/");
        let procs = HashMap::from([
            // Потерянный сервер с потомком.
            (10, proc(1, "node pnpm dev", &app)),
            (11, proc(10, "esbuild", root)),
            // Служба launchd.
            (12, proc(1, "node service", &app)),
            // Терминал: сервер остановить, оболочку нет.
            (20, proc(5, "-zsh", &app)),
            (21, proc(20, "npm run dev", &app)),
            // ИИ-сессия, её MCP и запущенный ею сервер.
            (30, proc(20, "claude", &app)),
            (31, proc(30, "node mcp", &app)),
            (32, proc(30, "zsh", &app)),
            (33, proc(32, "npm run dev", &app)),
            // Языковой сервер редактора.
            (40, proc(1, "zed", root)),
            (41, proc(40, "node tsserver", &app)),
            // cargo run, из которого запущен devmon.
            (50, proc(20, "cargo run", &app)),
        ]);
        let snap = Snapshot::new(
            procs,
            HashMap::new(),
            Some(HashSet::from([12])),
            home.0.clone(),
        );
        let pids: Vec<u32> = targets(&snap, "~/work/app", 50)
            .iter()
            .map(|t| t.pid)
            .collect();
        assert_eq!(pids, [10, 11, 21]);

        let full = format!("{}/", app.display());
        for query in ["app", "~/work/app", &full] {
            assert_eq!(find_project(&snap, query).unwrap(), "~/work/app");
        }
        assert!(find_project(&snap, "nope").is_err());
    }

    #[test]
    fn stubborn_process_needs_force() {
        use std::io::BufRead;
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' TERM; echo ready; while :; do sleep 0.1; done",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let pid = child.id();
        let proc = collect().unwrap().remove(&pid).unwrap();

        let left = terminate(vec![Target { pid, proc }], How::Ask).unwrap();
        assert_eq!(left.len(), 1);
        // Родитель его ещё не дождался, так что заодно проверяется, что зомби не считается живым.
        assert!(terminate(left, How::Force).unwrap().is_empty());
        child.wait().unwrap();
    }

    #[test]
    fn does_not_signal_reused_pid() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut stale = collect().unwrap().remove(&child.id()).unwrap();
        stale.started -= 100;
        let left = terminate(
            vec![Target {
                pid: child.id(),
                proc: stale,
            }],
            How::Force,
        )
        .unwrap();
        assert!(left.is_empty());
        assert!(
            child.try_wait().unwrap().is_none(),
            "чужой процесс остановлен"
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
