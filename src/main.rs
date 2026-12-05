//! Показывает, какие проекты и ИИ-сессии занимают память, и останавливает dev-серверы проекта.

mod autostart;
mod scan;
mod single;
mod stop;
mod ui;

use std::fmt::Write as _;
use std::io::Write as _;

use scan::{Snapshot, age, size};
use stop::How;

const ROWS_PER_GROUP: usize = 6;
const USAGE: &str = "\
devmon                 показать память по проектам и ИИ-сессиям
devmon stop <проект>   остановить dev-серверы проекта (спросит подтверждение)
devmon ui              открыть окно и иконку в строке меню (с --hidden только иконку)
devmon autostart on|off   запускать devmon.app при входе в систему
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        // Из Finder программа запускается без аргументов.
        [] if autostart::app_exe().is_some() => ui::run(true),
        [] => report(),
        ["stop", project] => stop_project(project),
        ["ui"] => ui::run(true),
        ["ui", "--hidden"] => ui::run(false),
        ["autostart", "on"] => autostart::set(true),
        ["autostart", "off"] => autostart::set(false),
        ["help" | "-h" | "--help"] => {
            print!("{USAGE}");
            Ok(())
        }
        _ => {
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("devmon: {e}");
        std::process::exit(1);
    }
}

fn report() -> Result<(), String> {
    let text = render(&Snapshot::take()?);
    // Ошибку записи игнорируем: `devmon | head` закрывает канал раньше времени.
    let _ = std::io::stdout().write_all(text.as_bytes());
    Ok(())
}

fn stop_project(query: &str) -> Result<(), String> {
    let snap = Snapshot::take()?;
    let project = stop::find_project(&snap, query)?;
    let targets = stop::targets(&snap, &project, std::os::unix::process::parent_id());
    let in_project = snap.groups.values().filter(|n| **n == project).count();
    let skipped = in_project - targets.len();
    if targets.is_empty() {
        println!("{project}: dev-серверов нет, останавливать нечего (других процессов: {skipped})");
        return Ok(());
    }

    println!("{project}, будут остановлены:");
    for t in &targets {
        let mem = size(t.proc.mem.unwrap_or(0));
        println!(
            "{:>9}  {:>6}  {}, {}",
            mem,
            t.pid,
            t.proc.label,
            age(t.proc.age_secs)
        );
    }
    let count = targets.len();
    let mem: u64 = targets.iter().filter_map(|t| t.proc.mem).sum();
    println!("Всего: {count}, {}", size(mem));
    if skipped > 0 {
        println!("Останутся ИИ-сессии, оболочки, редакторы и прочее: {skipped}");
    }
    if !confirm("Остановить?")? {
        println!("Отменено, ничего не остановлено");
        return Ok(());
    }

    let mut left = stop::terminate(targets, How::Ask)?;
    if !left.is_empty() {
        println!("Не реагируют на остановку: {} из {count}", left.len());
        if confirm("Завершить их принудительно? Несохранённые данные пропадут.")?
        {
            left = stop::terminate(left, How::Force)?;
        }
    }
    if left.is_empty() {
        println!("Готово, все процессы завершились");
        return Ok(());
    }
    Err(format!(
        "продолжают работать {} из {count}, PID: {}",
        left.len(),
        stop::pids(&left)
    ))
}

fn confirm(question: &str) -> Result<bool, String> {
    print!("{question} Введите «да»: ");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "да" | "yes" | "y"
    ))
}

fn render(snap: &Snapshot) -> String {
    let groups = snap.summary();
    let mut out = String::new();
    for g in &groups {
        let _ = writeln!(
            out,
            "{:>9}  {}  (процессов: {})",
            size(g.mem),
            g.name,
            g.count
        );
        for (label, r) in g.rows.iter().take(ROWS_PER_GROUP) {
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
        if g.rows.len() > ROWS_PER_GROUP {
            let rest: u64 = g.rows[ROWS_PER_GROUP..].iter().map(|(_, r)| r.mem).sum();
            let _ = writeln!(out, "{:>9}    остальные", size(rest));
        }
        out.push('\n');
    }
    let mem: u64 = groups.iter().map(|g| g.mem).sum();
    let orphans = snap
        .groups
        .keys()
        .filter(|pid| snap.is_orphan(**pid))
        .count();
    let count = snap.groups.len();
    let _ = writeln!(
        out,
        "Итого: {}, процессов: {count}, без родителя: {orphans}",
        size(mem)
    );
    let unknown = snap
        .groups
        .keys()
        .filter(|pid| snap.procs[pid].mem.is_none())
        .count();
    if unknown > 0 {
        let _ = writeln!(out, "Память неизвестна у процессов: {unknown}");
    }
    if snap.services.is_none() {
        out.push_str("Процессы без родителя не определялись: нет списка служб launchd\n");
    }
    out
}
