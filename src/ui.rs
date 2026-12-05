//! Окно и иконка в строке меню на Slint. Система опрашивается в фоновом потоке, окно только показывает.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::event_loop::EventLoop;
use slint::winit_030::winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::scan::{Group, Snapshot, age, size};
use crate::stop::{self, Target};

slint::include_modules!();

const REFRESH_EVERY: Duration = Duration::from_secs(5);
/// Пока окно закрыто, нужна только сумма в строке меню.
const REFRESH_HIDDEN: Duration = Duration::from_secs(60);
const TRAY_GROUPS: usize = 5;

enum Command {
    Refresh,
    Ask(String),
    Stop,
}

pub fn run() -> Result<(), String> {
    // Accessory: программа живёт в строке меню и не занимает место в Dock.
    let mut builder = EventLoop::with_user_event();
    builder.with_activation_policy(ActivationPolicy::Accessory);
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_event_loop_builder(builder)
        .select()
        .map_err(|e| e.to_string())?;

    let window = MainWindow::new().map_err(|e| e.to_string())?;
    let tray = Tray::new().map_err(|e| e.to_string())?;
    let visible = Arc::new(AtomicBool::new(true));
    window.set_lines(ModelRc::from(Rc::new(VecModel::<Line>::default())));

    let (tx, rx) = channel();
    let reopen = tx.clone();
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
    let shown = visible.clone();
    window.window().on_close_requested(move || {
        shown.store(false, Ordering::Relaxed);
        // Иначе при следующем открытии встретит устаревший вопрос об остановке.
        weak.unwrap().set_confirming(false);
        CloseRequestResponse::HideWindow
    });
    let weak = window.as_weak();
    let shown = visible.clone();
    tray.on_open(move || {
        let w = weak.unwrap();
        if let Err(e) = w.show() {
            eprintln!("devmon: окно не открылось: {e}");
            return;
        }
        shown.store(true, Ordering::Relaxed);
        w.window().with_winit_window(|w| w.focus_window());
        drop(reopen.send(Command::Refresh));
    });
    tray.on_quit(|| {
        // Ошибка возможна, только если цикл событий уже завершён.
        let _ = slint::quit_event_loop();
    });

    let view = View {
        window: window.as_weak(),
        tray: tray.as_weak(),
    };
    std::thread::spawn(move || worker(&rx, &view, &visible));
    window.show().map_err(|e| e.to_string())?;
    slint::run_event_loop().map_err(|e| e.to_string())
}

struct View {
    window: Weak<MainWindow>,
    tray: Weak<Tray>,
}

fn worker(rx: &Receiver<Command>, view: &View, visible: &AtomicBool) {
    let window = &view.window;
    let mut pending: Vec<Target> = Vec::new();
    refresh(view);
    loop {
        let wait = if visible.load(Ordering::Relaxed) {
            REFRESH_EVERY
        } else {
            REFRESH_HIDDEN
        };
        let sent = match rx.recv_timeout(wait) {
            Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => {
                refresh(view);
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
                refresh(view);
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

fn refresh(view: &View) {
    let result = Snapshot::take().map(|snap| {
        let groups = snap.summary();
        let mem = size(groups.iter().map(|g| g.mem).sum());
        let top: Vec<SharedString> = groups
            .iter()
            .take(TRAY_GROUPS)
            .map(|g| format!("{}  {}", size(g.mem), g.name).into())
            .collect();
        (mem, top, lines(&snap, groups))
    });
    let tray = view.tray.clone();
    // Ошибка значит, что программа завершается.
    let _ = view.window.upgrade_in_event_loop(move |w| match result {
        Ok((mem, top, lines)) => {
            w.set_total(format!("{mem}, {}", lines.0).into());
            // Меняем содержимое той же модели, чтобы список не прыгал в начало.
            if let Some(model) = w.get_lines().as_any().downcast_ref::<VecModel<Line>>() {
                model.set_vec(lines.1);
            }
            if let Some(tray) = tray.upgrade() {
                tray.set_mem(mem.into());
                tray.set_top(ModelRc::from(Rc::new(VecModel::from(top))));
            }
        }
        Err(e) => w.set_status(e.into()),
    });
}

/// Подпись к сумме памяти и строки списка.
fn lines(snap: &Snapshot, groups: Vec<Group>) -> (String, Vec<Line>) {
    let orphans = snap
        .groups
        .keys()
        .filter(|pid| snap.is_orphan(**pid))
        .count();
    let total = format!("процессов: {}, без родителя: {orphans}", snap.groups.len());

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
        let (_, lines) = lines(&snap, snap.summary());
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
