//! Снимок процессов и их распределение по проектам.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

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

#[derive(Clone)]
pub struct Proc {
    pub ppid: u32,
    pub label: String,
    pub cwd: Option<PathBuf>,
    /// None, если система не отдала данные.
    pub mem: Option<u64>,
    pub age_secs: u64,
    /// Вместе с PID отличает процесс от другого, получившего тот же PID позже.
    pub started: u64,
}

impl Proc {
    fn program(&self) -> &str {
        self.label.split(' ').next().unwrap_or("")
    }

    pub fn is_agent(&self) -> bool {
        AGENTS.contains(&self.program())
    }

    pub fn is_runtime(&self) -> bool {
        RUNTIMES.contains(&self.program())
    }

    pub fn is_shell(&self) -> bool {
        // Login-оболочка называется "-zsh".
        matches!(
            self.program().trim_start_matches('-'),
            "zsh" | "bash" | "sh" | "fish"
        )
    }
}

/// Чем занята память. Порядок вариантов это порядок на полосе в окне.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Потерянные процессы и их потомки.
    Forgotten,
    Project,
    /// ИИ-сессии и всё, что они запустили.
    Agent,
}

#[derive(Default)]
pub struct Row {
    pub count: usize,
    pub mem: u64,
    pub max_age: u64,
    pub orphans: usize,
    pub ports: BTreeSet<u16>,
}

pub struct Group {
    pub name: String,
    pub mem: u64,
    pub count: usize,
    /// Память по видам, в порядке вариантов `Kind`.
    pub by_kind: [u64; 3],
    pub forgotten: usize,
    pub forgotten_age: u64,
    /// Потерянные первыми, затем по памяти.
    pub rows: Vec<(String, Row)>,
}

pub struct Snapshot {
    pub procs: HashMap<u32, Proc>,
    pub groups: HashMap<u32, String>,
    pub home: PathBuf,
    ports: HashMap<u32, BTreeSet<u16>>,
    /// None, если список служб launchd получить не удалось.
    pub services: Option<HashSet<u32>>,
}

impl Snapshot {
    pub fn take() -> Result<Self, String> {
        let home = std::env::home_dir().ok_or("could not find the home folder")?;
        let procs = collect()?;
        let ports = run("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"]);
        let services = run("launchctl", &["list"]);
        Ok(Self::new(
            procs,
            ports.map(|s| parse_lsof(&s)).unwrap_or_default(),
            services.map(|s| parse_launchctl(&s)),
            home,
        ))
    }

    pub fn new(
        procs: HashMap<u32, Proc>,
        ports: HashMap<u32, BTreeSet<u16>>,
        services: Option<HashSet<u32>>,
        home: PathBuf,
    ) -> Self {
        let mut snap = Self {
            procs,
            groups: HashMap::new(),
            home,
            ports,
            services,
        };
        snap.groups = snap
            .procs
            .keys()
            .filter_map(|pid| Some((*pid, snap.group_of(*pid)?)))
            .collect();
        snap
    }

    /// Сам процесс и его предки, от ближнего к дальнему, без launchd.
    pub fn lineage(&self, pid: u32) -> Vec<u32> {
        let mut chain = Vec::new();
        let mut cur = pid;
        // Проверка на повтор: снимок не атомарный, из-за переиспользованных PID возможен цикл.
        while cur > 1 && !chain.contains(&cur) {
            let Some(p) = self.procs.get(&cur) else { break };
            chain.push(cur);
            cur = p.ppid;
        }
        chain
    }

    /// Группа самого процесса или ближайшего предка, у которого она есть.
    fn group_of(&self, pid: u32) -> Option<String> {
        for p in self.lineage(pid).iter().map(|id| &self.procs[id]) {
            if let Some(root) = p.cwd.as_deref().and_then(|c| project_root(c, &self.home)) {
                return Some(short(&root, &self.home));
            }
            if p.is_agent() {
                let cwd = p
                    .cwd
                    .as_deref()
                    .map_or("?".into(), |c| short(c, &self.home));
                return Some(format!("{} in {cwd}", p.program()));
            }
        }
        self.procs[&pid]
            .is_runtime()
            .then(|| crate::i18n::t().no_project.to_string())
    }

    /// Без списка служб не отличить потерянный процесс от службы, тогда всегда false.
    pub fn is_orphan(&self, pid: u32) -> bool {
        let p = &self.procs[&pid];
        p.ppid == 1 && p.is_runtime() && self.services.as_ref().is_some_and(|s| !s.contains(&pid))
    }

    /// Решает ближайший предок: ИИ-сессия внутри потерянного процесса не считается забытой.
    pub fn kind(&self, pid: u32) -> Kind {
        self.lineage(pid)
            .into_iter()
            .find_map(|p| {
                if self.procs[&p].is_agent() {
                    Some(Kind::Agent)
                } else {
                    self.is_orphan(p).then_some(Kind::Forgotten)
                }
            })
            .unwrap_or(Kind::Project)
    }

    /// Группы по убыванию памяти.
    pub fn summary(&self) -> Vec<Group> {
        let mut groups: HashMap<&str, HashMap<&str, Row>> = HashMap::new();
        for (pid, name) in &self.groups {
            let p = &self.procs[pid];
            let row = groups.entry(name).or_default().entry(&p.label).or_default();
            row.count += 1;
            row.mem += p.mem.unwrap_or(0);
            row.max_age = row.max_age.max(p.age_secs);
            row.orphans += usize::from(self.is_orphan(*pid));
            row.ports.extend(self.ports.get(pid).into_iter().flatten());
        }
        let mut groups: Vec<Group> = groups
            .into_iter()
            .map(|(name, rows)| {
                let mut rows: Vec<_> = rows.into_iter().map(|(l, r)| (l.to_string(), r)).collect();
                rows.sort_by(|a, b| {
                    (b.1.orphans > 0, b.1.mem)
                        .cmp(&(a.1.orphans > 0, a.1.mem))
                        .then_with(|| a.0.cmp(&b.0))
                });
                Group {
                    name: name.to_string(),
                    mem: rows.iter().map(|(_, r)| r.mem).sum(),
                    count: rows.iter().map(|(_, r)| r.count).sum(),
                    by_kind: [0; 3],
                    forgotten: 0,
                    forgotten_age: 0,
                    rows,
                }
            })
            .collect();
        for g in &mut groups {
            for pid in self
                .groups
                .iter()
                .filter(|(_, n)| **n == g.name)
                .map(|(pid, _)| *pid)
            {
                let (p, kind) = (&self.procs[&pid], self.kind(pid));
                g.by_kind[kind as usize] += p.mem.unwrap_or(0);
                if kind == Kind::Forgotten {
                    g.forgotten += 1;
                    g.forgotten_age = g.forgotten_age.max(p.age_secs);
                }
            }
        }
        groups.sort_by(|a, b| b.mem.cmp(&a.mem).then_with(|| a.name.cmp(&b.name)));
        groups
    }
}

pub fn collect() -> Result<HashMap<u32, Proc>, String> {
    let mut sys =
        System::new().map_err(|e| format!("could not list processes: {e}"))?;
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
        // Зомби уже завершился и памяти не держит, его лишь не дождался родитель.
        .filter(|(pid, p)| pid.as_u32() != own_pid && p.status() != ProcessStatus::Zombie)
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
                started: p.start_time(),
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
            eprintln!("devmon: {program} failed to start: {e}");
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
/// Рабочая копия (git worktree) считается частью основного репозитория: так её создают
/// bb, Codex, Claude и T3, обычно в скрытой папке.
fn project_root(cwd: &Path, home: &Path) -> Option<PathBuf> {
    if !cwd.starts_with(home) {
        return None;
    }
    let inside = || cwd.ancestors().take_while(|d| *d != home);
    let root = match inside().find(|d| d.join(".git").exists()) {
        Some(dir) => main_repo(dir).unwrap_or_else(|| dir.to_path_buf()),
        None => inside()
            .find(|d| MANIFESTS.iter().any(|m| d.join(m).exists()))?
            .to_path_buf(),
    };
    let first = root.strip_prefix(home).ok()?.components().next()?;
    let first = first.as_os_str().to_string_lossy();
    (!first.starts_with('.') && first != "Library").then_some(root)
}

/// В рабочей копии `.git` это файл со строкой "gitdir: <репозиторий>/.git/worktrees/<имя>".
fn main_repo(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(".git")).ok()?;
    // Путь бывает относительным; join оставляет абсолютный как есть.
    let gitdir = dir
        .join(text.strip_prefix("gitdir:")?.trim())
        .canonicalize()
        .ok()?;
    let worktrees = gitdir.parent().filter(|p| p.ends_with(".git/worktrees"))?;
    Some(worktrees.parent()?.parent()?.to_path_buf())
}

pub fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    let t = crate::i18n::t();
    if mb >= 1024.0 {
        format!("{:.1} {}", mb / 1024.0, t.gb)
    } else {
        format!("{mb:.0} {}", t.mb)
    }
}

pub fn age(secs: u64) -> String {
    let t = crate::i18n::t();
    match secs {
        0..3600 => format!("{} {}", secs / 60, t.min),
        3600..86400 => format!("{} {}", secs / 3600, t.hour),
        _ => format!("{} {}", secs / 86400, t.day),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn cmd(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    pub fn proc(ppid: u32, label: &str, cwd: &Path) -> Proc {
        Proc {
            ppid,
            label: label.into(),
            cwd: Some(cwd.into()),
            mem: Some(1_048_576),
            age_secs: 60,
            started: 1,
        }
    }

    /// Временная домашняя папка, удаляется вместе со значением.
    pub struct Home(pub PathBuf);

    impl Home {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("devmon-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("work/app/.git/worktrees/w1")).unwrap();
            Self(dir.canonicalize().unwrap())
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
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
    fn worktree_belongs_to_main_repo() {
        let home = Home::new("worktree");
        let app = home.0.join("work/app");
        let absolute = home.0.join(".bb/w1");
        let relative = home.0.join(".codex/w1");
        let plugin = home.0.join(".claude/plugin");
        std::fs::create_dir_all(absolute.join("src")).unwrap();
        std::fs::create_dir_all(&relative).unwrap();
        std::fs::create_dir_all(plugin.join(".git")).unwrap();
        let gitdir = format!("gitdir: {}/.git/worktrees/w1\n", app.display());
        std::fs::write(absolute.join(".git"), gitdir).unwrap();
        std::fs::write(
            relative.join(".git"),
            "gitdir: ../../work/app/.git/worktrees/w1\n",
        )
        .unwrap();

        assert_eq!(
            project_root(&absolute.join("src"), &home.0),
            Some(app.clone())
        );
        assert_eq!(project_root(&relative, &home.0), Some(app));
        assert_eq!(project_root(&plugin, &home.0), None);
        assert_eq!(project_root(&home.0, &home.0), None);
    }

    #[test]
    fn groups_by_project_and_marks_orphans() {
        let home = Home::new("groups");
        let app = home.0.join("work/app");
        let root = Path::new("/");
        let procs = HashMap::from([
            (10, proc(1, "node server", &app)),
            (11, proc(10, "esbuild", root)),
            (12, proc(1, "node service", &app)),
            (20, proc(5, "claude", &home.0.join("work"))),
            (21, proc(20, "node mcp", root)),
            (30, proc(1, "Finder", root)),
        ]);
        let snap = Snapshot::new(
            procs,
            HashMap::new(),
            Some(HashSet::from([12])),
            home.0.clone(),
        );
        assert_eq!(snap.groups[&10], "~/work/app");
        assert_eq!(snap.groups[&11], "~/work/app");
        assert_eq!(snap.groups[&21], "claude in ~/work");
        assert!(!snap.groups.contains_key(&30));
        assert!(snap.is_orphan(10) && !snap.is_orphan(12));
        // Потомок потерянного сервера тоже забыт, служба launchd нет.
        assert_eq!(
            (snap.kind(11), snap.kind(12)),
            (Kind::Forgotten, Kind::Project)
        );
        assert_eq!(snap.kind(21), Kind::Agent);
        let app = &snap.summary()[0];
        assert_eq!((app.count, app.forgotten), (3, 2));
        assert_eq!(app.by_kind.iter().sum::<u64>(), app.mem);
    }
}
