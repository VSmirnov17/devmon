//! Окно на Slint. Система опрашивается в фоновом потоке, окно только показывает.

use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::scan::{Snapshot, age, size};
use crate::stop::{self, Target};

slint::include_modules!();

const REFRESH_EVERY: Duration = Duration::from_secs(5);

enum Command {
    Refresh,
    Ask(String),
    Stop,
}

pub fn run() -> Result<(), String> {
    let window = MainWindow::new().map_err(|e| e.to_string())?;
    window.set_lines(ModelRc::from(Rc::new(VecModel::<Line>::default())));

    let (tx, rx) = channel();
    // Ошибка send значит, что фоновый поток завершился вместе с окном.
    let send = tx.clone();
    window.on_refresh(move || drop(send.send(Command::Refresh)));
    let send = tx.clone();
    let weak = window.as_weak();
    window.on_ask(move |project| {
        weak.unwrap().set_busy(true);
        drop(send.send(Command::Ask(project.into())));
    });
    let weak = window.as_weak();
    window.on_stop(move || {
        let w = weak.unwrap();
        w.set_confirming(false);
        w.set_busy(true);
        w.set_status("Останавливаю…".into());
        drop(tx.send(Command::Stop));
    });

    let weak = window.as_weak();
    std::thread::spawn(move || worker(&rx, &weak));
    window.run().map_err(|e| e.to_string())
}

fn worker(rx: &Receiver<Command>, window: &Weak<MainWindow>) {
    let mut pending: Vec<Target> = Vec::new();
    refresh(window);
    loop {
        let sent = match rx.recv_timeout(REFRESH_EVERY) {
            Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => {
                refresh(window);
                Ok(())
            }
            Ok(Command::Ask(project)) => match Snapshot::take() {
                Ok(snap) => {
                    pending = stop::targets(&snap, &project, std::os::unix::process::parent_id());
                    ask(window, &project, &pending)
                }
                Err(e) => finish(window, e),
            },
            Ok(Command::Stop) => {
                let count = pending.len();
                let text = match stop::terminate(std::mem::take(&mut pending)) {
                    Ok(left) if left.is_empty() => format!("Остановлено процессов: {count}"),
                    Ok(left) => {
                        let pids: Vec<_> = left.iter().map(|t| t.pid.to_string()).collect();
                        format!(
                            "Не завершились {} из {count}, PID: {}",
                            left.len(),
                            pids.join(", ")
                        )
                    }
                    Err(e) => e,
                };
                refresh(window);
                finish(window, text)
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if sent.is_err() {
            return;
        }
    }
}

fn finish(window: &Weak<MainWindow>, text: String) -> Result<(), slint::EventLoopError> {
    window.upgrade_in_event_loop(move |w| {
        w.set_busy(false);
        w.set_status(text.into());
    })
}

fn ask(
    window: &Weak<MainWindow>,
    project: &str,
    targets: &[Target],
) -> Result<(), slint::EventLoopError> {
    if targets.is_empty() {
        return finish(window, format!("{project}: останавливать уже нечего"));
    }
    let mem: u64 = targets.iter().filter_map(|t| t.proc.mem).sum();
    let title = format!(
        "Остановить в {project}? Процессов: {}, {}",
        targets.len(),
        size(mem)
    );
    let lines: Vec<SharedString> = targets
        .iter()
        .map(|t| {
            let mem = size(t.proc.mem.unwrap_or(0));
            format!(
                "{mem}, {}, {}, PID {}",
                t.proc.label,
                age(t.proc.age_secs),
                t.pid
            )
            .into()
        })
        .collect();
    window.upgrade_in_event_loop(move |w| {
        w.set_busy(false);
        w.set_status("".into());
        w.set_confirm_title(title.into());
        w.set_confirm_lines(ModelRc::from(Rc::new(VecModel::from(lines))));
        w.set_confirming(true);
    })
}

fn refresh(window: &Weak<MainWindow>) {
    let result = Snapshot::take().map(|snap| lines(&snap));
    // Ошибка значит, что окно закрыто; поток завершится на следующей команде.
    let _ = window.upgrade_in_event_loop(move |w| match result {
        Ok((total, lines)) => {
            w.set_total(total.into());
            // Меняем содержимое той же модели, чтобы список не прыгал в начало.
            if let Some(model) = w.get_lines().as_any().downcast_ref::<VecModel<Line>>() {
                model.set_vec(lines);
            }
        }
        Err(e) => w.set_status(e.into()),
    });
}

fn lines(snap: &Snapshot) -> (String, Vec<Line>) {
    let groups = snap.summary();
    let mem: u64 = groups.iter().map(|g| g.mem).sum();
    let orphans = snap
        .groups
        .keys()
        .filter(|pid| snap.is_orphan(**pid))
        .count();
    let total = format!(
        "{}, процессов: {}, без родителя: {orphans}",
        size(mem),
        snap.groups.len()
    );

    let own_parent = std::os::unix::process::parent_id();
    let mut out = Vec::new();
    for g in groups {
        // Как и в `devmon stop`, останавливать можно только проекты.
        let stoppable = if g.name.starts_with("~/") {
            stop::targets(snap, &g.name, own_parent).len()
        } else {
            0
        };
        out.push(Line {
            header: true,
            mem: size(g.mem).into(),
            text: g.name.as_str().into(),
            project: g.name.as_str().into(),
            stoppable: stoppable as i32,
            ..Default::default()
        });
        for (label, r) in g.rows {
            let mut note = age(r.max_age);
            if !r.ports.is_empty() {
                let ports: Vec<_> = r.ports.iter().map(u16::to_string).collect();
                note = format!("порт {}, {note}", ports.join(", "));
            }
            if r.orphans > 0 {
                note = format!("без родителя: {}, {note}", r.orphans);
            }
            out.push(Line {
                mem: size(r.mem).into(),
                text: format!("{}× {label}", r.count).into(),
                note: note.into(),
                orphan: r.orphans > 0,
                ..Default::default()
            });
        }
    }
    (total, out)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::scan::tests::{Home, proc};

    #[test]
    fn stop_button_only_where_something_can_be_stopped() {
        let home = Home::new("ui");
        let app = home.0.join("work/app");
        let procs = HashMap::from([
            (10, proc(1, "node pnpm dev", &app)),
            (20, proc(5, "claude", &home.0.join("work"))),
        ]);
        let snap = Snapshot::new(procs, HashMap::new(), Some(HashSet::new()), home.0.clone());
        let (_, lines) = lines(&snap);
        let headers: Vec<_> = lines.iter().filter(|l| l.header).collect();
        let stoppable = |name: &str| {
            headers
                .iter()
                .find(|l| l.project == name)
                .unwrap()
                .stoppable
        };
        assert_eq!(stoppable("~/work/app"), 1);
        assert_eq!(stoppable("claude в ~/work"), 0);
        assert!(
            lines
                .iter()
                .any(|l| l.orphan && l.text == "1× node pnpm dev")
        );
    }
}
