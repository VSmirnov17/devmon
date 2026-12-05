//! Показывает, какие проекты и ИИ-сессии занимают память. Ничего не останавливает и не удаляет.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const AGENTS: &[&str] = &["claude", "codex", "opencode", "opencode-cli"];
const RUNTIMES: &[&str] = &[
    "node",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "python",
    "python3",
    "Python",
    "uv",
    "uvx",
    "ruby",
    "java",
    "cargo",
    "rust-analyzer",
];
const MANIFESTS: &[&str] = &["package.json", "Cargo.toml", "pyproject.toml", "go.mod"];
const ROWS_PER_GROUP: usize = 6;

struct Proc {
    ppid: u32,
    label: String,
    cwd: Option<PathBuf>,
    /// None, если система не отдала данные.
    mem: Option<u64>,
    age_secs: u64,
}

impl Proc {
    fn program(&self) -> &str {
        self.label.split(' ').next().unwrap_or("")
    }
}

#[derive(Default)]
struct Row {
    count: usize,
    mem: u64,
    max_age: u64,
    orphans: usize,
    ports: BTreeSet<u16>,
}

fn main() {
    let Some(home) = std::env::home_dir() else {
        eprintln!("devmon: не удалось определить домашнюю папку");
        std::process::exit(1);
    };
    let procs = collect().unwrap_or_else(|e| {
        eprintln!("devmon: не удалось получить список процессов: {e}");
        std::process::exit(1);
    });
    let ports = run("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"]).map(|s| parse_lsof(&s));
    let services = run("launchctl", &["list"]).map(|s| parse_launchctl(&s));
    let report = render(&procs, &ports.unwrap_or_default(), services.as_ref(), &home);
    // Ошибку записи игнорируем: `devmon | head` закрывает канал раньше времени.
    let _ = std::io::stdout().write_all(report.as_bytes());
}

fn collect() -> Result<HashMap<u32, Proc>, sysinfo::Error> {
    let mut sys = System::new()?;
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always),
    );
    let own_pid = std::process::id();
    Ok(sys
        .processes()
        .iter()
        .filter(|(pid, _)| pid.as_u32() != own_pid)
        .map(|(pid, p)| {
            let cmd: Vec<String> = p
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let proc = Proc {
                ppid: p.parent().map_or(0, |pp| pp.as_u32()),
                label: label(&cmd, &p.name().to_string_lossy()),
                cwd: p.cwd().map(Path::to_path_buf),
                mem: footprint(pid.as_u32()),
                age_secs: p.run_time(),
            };
            (pid.as_u32(), proc)
        })
        .collect())
}

/// Память вместе со сжатой. RSS у простаивающих процессов macOS почти нулевой.
fn footprint(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: буфер имеет тип, который соответствует RUSAGE_INFO_V4, и из одних нулей он корректен.
    unsafe {
        let rc = libc::proc_pid_rusage(pid as i32, libc::RUSAGE_INFO_V4, info.as_mut_ptr().cast());
        (rc == 0).then(|| info.assume_init().ri_phys_footprint)
    }
}

/// Короткое имя: программа и до двух аргументов. На первом флаге останавливаемся,
/// чтобы не вывести токен вроде `--api-key XXX`.
fn label(cmd: &[String], name: &str) -> String {
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let Some(first) = cmd.first().filter(|s| !s.is_empty()) else {
        return name.to_string();
    };
    // node-программы часто заменяют argv[0] целой строкой: "npm run dev --port 5180".
    let mut words: Vec<&str> = if first.starts_with('/') {
        vec![first]
    } else {
        first.split_whitespace().collect()
    };
    words.extend(cmd[1..].iter().map(String::as_str));
    let args = words[1..]
        .iter()
        .filter(|a| !a.is_empty() && !matches!(**a, "-y" | "-m"))
        .take_while(|a| !a.starts_with('-') && !a.contains(['=', '\n']) && !a.contains("://"))
        .take(2);
    let mut out = base(words[0]);
    for a in args {
        out.push(' ');
        out.extend(base(a).chars().take(28));
    }
    out
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    match Command::new(program).args(args).output() {
        Ok(out) => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        Err(e) => {
            eprintln!("devmon: {program} не запустился: {e}");
            None
        }
    }
}

fn parse_lsof(out: &str) -> HashMap<u32, BTreeSet<u16>> {
    let mut ports: HashMap<u32, BTreeSet<u16>> = HashMap::new();
    let mut pid = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
        } else if let (Some(pid), Some(addr)) = (pid, line.strip_prefix('n'))
            && let Some(port) = addr.rsplit(':').next().and_then(|p| p.parse().ok())
        {
            ports.entry(pid).or_default().insert(port);
        }
    }
    ports
}

/// PID служб launchd: у них родитель тоже 1, но они не потерянные.
fn parse_launchctl(out: &str) -> HashSet<u32> {
    out.lines()
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Ближайший git-репозиторий, а без него ближайшая папка с манифестом.
fn project_root(cwd: &Path, home: &Path) -> Option<PathBuf> {
    let first = cwd.strip_prefix(home).ok()?.components().next()?;
    let first = first.as_os_str().to_string_lossy();
    if first.starts_with('.') || first == "Library" {
        return None;
    }
    let inside = || cwd.ancestors().take_while(|d| *d != home);
    inside()
        .find(|d| d.join(".git").exists())
        .or_else(|| inside().find(|d| MANIFESTS.iter().any(|m| d.join(m).exists())))
        .map(Path::to_path_buf)
}

fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Группа самого процесса или ближайшего предка, у которого она есть.
fn group_of(pid: u32, procs: &HashMap<u32, Proc>, home: &Path) -> Option<String> {
    let mut cur = pid;
    // Ограничение на случай цикла из-за переиспользованных PID.
    for _ in 0..64 {
        let Some(p) = procs.get(&cur).filter(|_| cur > 1) else {
            break;
        };
        if let Some(root) = p.cwd.as_deref().and_then(|c| project_root(c, home)) {
            return Some(short(&root, home));
        }
        if AGENTS.contains(&p.program()) {
            let cwd = p.cwd.as_deref().map_or("?".into(), |c| short(c, home));
            return Some(format!("{} в {cwd}", p.program()));
        }
        cur = p.ppid;
    }
    RUNTIMES
        .contains(&procs.get(&pid)?.program())
        .then(|| "Без проекта".to_string())
}

fn render(
    procs: &HashMap<u32, Proc>,
    ports: &HashMap<u32, BTreeSet<u16>>,
    services: Option<&HashSet<u32>>,
    home: &Path,
) -> String {
    let mut groups: HashMap<String, HashMap<&str, Row>> = HashMap::new();
    let mut unknown = 0;
    for (pid, p) in procs {
        let Some(group) = group_of(*pid, procs, home) else {
            continue;
        };
        unknown += usize::from(p.mem.is_none());
        let row = groups
            .entry(group)
            .or_default()
            .entry(&p.label)
            .or_default();
        row.count += 1;
        row.mem += p.mem.unwrap_or(0);
        row.max_age = row.max_age.max(p.age_secs);
        // Без списка служб не отличить потерянный процесс от службы, поэтому не помечаем.
        let orphan = p.ppid == 1
            && RUNTIMES.contains(&p.program())
            && services.is_some_and(|s| !s.contains(pid));
        row.orphans += usize::from(orphan);
        row.ports.extend(ports.get(pid).into_iter().flatten());
    }

    let total = |rows: &HashMap<&str, Row>| rows.values().map(|r| r.mem).sum::<u64>();
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by(|a, b| total(&b.1).cmp(&total(&a.1)).then_with(|| a.0.cmp(&b.0)));

    let mut out = String::new();
    let (mut sum, mut count, mut orphans) = (0, 0, 0);
    for (name, rows) in groups {
        let mem = total(&rows);
        let n: usize = rows.values().map(|r| r.count).sum();
        sum += mem;
        count += n;
        orphans += rows.values().map(|r| r.orphans).sum::<usize>();
        let _ = writeln!(out, "{:>9}  {name}  (процессов: {n})", size(mem));

        let mut rows: Vec<_> = rows.into_iter().collect();
        // Потерянные первыми, чтобы их не скрыл лимит строк.
        rows.sort_by(|a, b| {
            (b.1.orphans > 0, b.1.mem)
                .cmp(&(a.1.orphans > 0, a.1.mem))
                .then_with(|| a.0.cmp(b.0))
        });
        for (label, r) in rows.iter().take(ROWS_PER_GROUP) {
            let _ = write!(
                out,
                "{:>9}    {}× {label}, {}",
                size(r.mem),
                r.count,
                age(r.max_age)
            );
            if !r.ports.is_empty() {
                let list: Vec<_> = r.ports.iter().map(u16::to_string).collect();
                let _ = write!(out, ", порт {}", list.join(", "));
            }
            if r.orphans > 0 {
                let _ = write!(out, "  [без родителя: {}]", r.orphans);
            }
            out.push('\n');
        }
        if rows.len() > ROWS_PER_GROUP {
            let rest: u64 = rows[ROWS_PER_GROUP..].iter().map(|(_, r)| r.mem).sum();
            let _ = writeln!(out, "{:>9}    остальные", size(rest));
        }
        out.push('\n');
    }
    let _ = writeln!(
        out,
        "Итого: {}, процессов: {count}, без родителя: {orphans}",
        size(sum)
    );
    if unknown > 0 {
        let _ = writeln!(out, "Память неизвестна у процессов: {unknown}");
    }
    if services.is_none() {
        out.push_str("Процессы без родителя не определялись: нет списка служб launchd\n");
    }
    out
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} ГБ", mb / 1024.0)
    } else {
        format!("{mb:.0} МБ")
    }
}

fn age(secs: u64) -> String {
    match secs {
        0..3600 => format!("{} мин", secs / 60),
        3600..86400 => format!("{} ч", secs / 3600),
        _ => format!("{} дн", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn proc(ppid: u32, label: &str, cwd: &Path) -> Proc {
        Proc {
            ppid,
            label: label.into(),
            cwd: Some(cwd.into()),
            mem: Some(1_048_576),
            age_secs: 60,
        }
    }

    #[test]
    fn label_is_short_and_hides_secrets() {
        assert_eq!(
            label(&cmd(&["node", "/x/bin/pnpm", "dev"]), ""),
            "node pnpm dev"
        );
        assert_eq!(label(&cmd(&["npm run dev --port 5180"]), ""), "npm run dev");
        assert_eq!(
            label(&cmd(&["npx", "-y", "@a/mcp", "--api-key", "SECRET"]), ""),
            "npx mcp"
        );
        assert_eq!(label(&cmd(&["srv", "--token", "SECRET"]), ""), "srv");
        assert_eq!(label(&cmd(&["srv", "postgres://u:SECRET@h/db"]), ""), "srv");
        assert_eq!(label(&[], "kernel"), "kernel");
    }

    #[test]
    fn parses_system_tools() {
        let ports = parse_lsof("p10\nf3\nn127.0.0.1:3000\nf4\nn[::1]:3001\np11\nf5\nn*:80\n");
        assert_eq!(ports[&10], BTreeSet::from([3000, 3001]));
        assert_eq!(ports[&11], BTreeSet::from([80]));
        assert_eq!(
            parse_launchctl("PID\tStatus\tLabel\n-\t0\ta\n42\t0\tb\n"),
            HashSet::from([42])
        );
    }

    #[test]
    fn groups_by_project_and_marks_orphans() {
        let home = std::env::temp_dir().join(format!("devmon-test-{}", std::process::id()));
        let app = home.join("work/app");
        std::fs::create_dir_all(app.join(".git")).unwrap();
        std::fs::create_dir_all(app.join("web")).unwrap();
        std::fs::write(app.join("web/package.json"), "{}").unwrap();

        let root = Path::new("/");
        let procs = HashMap::from([
            (10, proc(1, "node server", &app.join("web"))),
            (11, proc(10, "esbuild", root)),
            (12, proc(1, "node service", &app)),
            (20, proc(5, "claude", &home.join("work"))),
            (21, proc(20, "node mcp", root)),
            (30, proc(1, "Finder", root)),
        ]);
        let group = |pid| group_of(pid, &procs, &home);
        assert_eq!(group(10).as_deref(), Some("~/work/app"));
        assert_eq!(group(11).as_deref(), Some("~/work/app"));
        assert_eq!(group(21).as_deref(), Some("claude в ~/work"));
        assert_eq!(group(30), None);

        let services = HashSet::from([12]);
        let out = render(&procs, &HashMap::new(), Some(&services), &home);
        assert!(out.contains("процессов: 5, без родителя: 1"), "{out}");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
