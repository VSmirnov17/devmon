//! Окно, иконка в строке меню и окошко под ней. Система опрашивается в фоновом потоке.

use std::cell::Cell;
use std::collections::HashSet;
use std::os::unix::net::UnixListener;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSScreen};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::event_loop::EventLoop;
use slint::winit_030::winit::platform::macos::{
    ActivationPolicy, EventLoopBuilderExtMacOS, WindowAttributesExtMacOS,
};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, LogicalPosition, Model, ModelRc, SharedString, VecModel,
    Weak,
};

use crate::autostart;
use crate::i18n::{self, fill};
use crate::scan::{self, Snapshot, age, size};
use crate::single;
use crate::stop::{self, How, Target};

slint::include_modules!();

const REFRESH_EVERY: Duration = Duration::from_secs(5);
/// Пока окна закрыты, нужна только сумма в строке меню.
const REFRESH_HIDDEN: Duration = Duration::from_secs(60);
const POPOVER_GROUPS: usize = 5;
const POPOVER_WIDTH: f64 = 320.0;
/// Нажатие на иконку сначала забирает фокус у окошка, и оно прячется. Без этой паузы то же
/// нажатие открыло бы его снова.
const REOPEN_PAUSE: Duration = Duration::from_millis(300);

enum Command {
    Refresh,
    Ask(String),
    Stop,
}

#[derive(Clone)]
struct View {
    window: Weak<MainWindow>,
    popover: Weak<Popover>,
    tray: Weak<Tray>,
    /// Видно ли хоть одно окно: от этого зависит частота опроса.
    visible: Arc<AtomicBool>,
}

/// Без `show` появляется только иконка: так программа стартует при входе в систему.
pub fn run(show: bool) -> Result<(), String> {
    i18n::load();
    let path = single::socket()?;
    let claimed = single::claim(&path, show).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(listener) = claimed else {
        println!("devmon is already running, see its menu bar icon");
        return Ok(());
    };
    start(show, listener).map_err(|e| e.to_string())
}

fn start(show: bool, listener: UnixListener) -> Result<(), slint::PlatformError> {
    // Accessory: программа живёт в строке меню и не занимает место в Dock.
    let mut builder = EventLoop::with_user_event();
    builder.with_activation_policy(ActivationPolicy::Accessory);
    // Обоим окнам оставляем системную рамку ради скруглений и тени, но прячем заголовок.
    let buttons_hidden = Rc::new(Cell::new(false));
    let hidden = buttons_hidden.clone();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_event_loop_builder(builder)
        .with_winit_window_attributes_hook(move |attributes| {
            attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true)
                .with_titlebar_buttons_hidden(hidden.get())
        })
        .select()?;

    // Атрибуты применяются при первом обращении к window().
    let window = MainWindow::new()?;
    window.window();
    buttons_hidden.set(true);
    let popover = Popover::new()?;
    popover.window();
    let tray = Tray::new()?;
    apply_language(&window, &popover, &tray);

    window.set_groups(ModelRc::from(Rc::new(VecModel::<Group>::default())));
    popover.set_groups(ModelRc::from(Rc::new(VecModel::<Group>::default())));

    let view = View {
        window: window.as_weak(),
        popover: popover.as_weak(),
        tray: tray.as_weak(),
        visible: Arc::new(AtomicBool::new(show)),
    };
    let (tx, rx) = channel();
    connect_window(&window, &view, &tx);
    connect_popover(&popover, &tray, &view, &tx);

    let reopen = {
        let (view, tx) = (view.clone(), tx.clone());
        Reopen::new(Box::new(move || present(&view.window.unwrap(), &view, &tx)))
    };
    // AppKit ставит свой обработчик при запуске цикла событий, поэтому наш ставим после него.
    // Менеджер событий не удерживает обработчик, он живёт в `reopen` до конца функции.
    let handler = reopen.clone();
    slint::Timer::single_shot(Duration::ZERO, move || handler.listen());

    let (v, send) = (view.clone(), tx.clone());
    std::thread::spawn(move || {
        single::serve(&listener, || {
            let (view, tx) = (v.clone(), send.clone());
            // Ошибка возможна, только если цикл событий уже завершён.
            let _ = v
                .window
                .upgrade_in_event_loop(move |w| present(&w, &view, &tx));
        });
    });
    std::thread::spawn(move || worker(&rx, &view));
    if show {
        window.show()?;
    }
    slint::run_event_loop()
}

define_class!(
    // SAFETY: у NSObject нет требований к наследникам, Drop у Reopen нет.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Box<dyn Fn()>]
    /// Повторный запуск devmon.app: macOS не создаёт вторую копию, а шлёт событие первой.
    struct Reopen;

    impl Reopen {
        #[unsafe(method(reopen:reply:))]
        fn reopen(&self, _event: *mut AnyObject, _reply: *mut AnyObject) {
            (self.ivars())();
        }
    }
);

impl Reopen {
    fn new(action: Box<dyn Fn()>) -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("окна создаются в главном потоке");
        let this = Self::alloc(mtm).set_ivars(action);
        // SAFETY: обычный init у NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn listen(&self) {
        let class = u32::from_be_bytes(*b"aevt");
        let id = u32::from_be_bytes(*b"rapp");
        // SAFETY: сигнатуры совпадают с NSAppleEventManager, метод reopen:reply: объявлен выше.
        unsafe {
            let manager: Retained<AnyObject> =
                msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
            let _: () = msg_send![
                &*manager,
                setEventHandler: self,
                andSelector: sel!(reopen:reply:),
                forEventClass: class,
                andEventID: id,
            ];
        }
    }
}

// Ошибка send ниже значит, что фоновый поток завершился вместе с программой.

fn connect_window(window: &MainWindow, view: &View, tx: &Sender<Command>) {
    let (weak, send) = (window.as_weak(), tx.clone());
    window.on_ask(move |id| {
        weak.unwrap().set_busy(true);
        drop(send.send(Command::Ask(id.into())));
    });
    let (weak, send) = (window.as_weak(), tx.clone());
    window.on_stop(move || {
        let w = weak.unwrap();
        w.set_confirming(false);
        w.set_busy(true);
        w.set_status(i18n::t().stopping.into());
        drop(send.send(Command::Stop));
    });
    let view = view.clone();
    window.window().on_close_requested(move || {
        // Иначе при следующем открытии встретит устаревший вопрос об остановке.
        view.window.unwrap().set_confirming(false);
        view.visible.store(
            view.popover.unwrap().window().is_visible(),
            Ordering::Relaxed,
        );
        CloseRequestResponse::HideWindow
    });
}

fn connect_popover(popover: &Popover, tray: &Tray, view: &View, tx: &Sender<Command>) {
    let hidden_at = Rc::new(Cell::new(None::<Instant>));
    let hide = {
        let (view, hidden_at) = (view.clone(), hidden_at.clone());
        move || {
            let p = view.popover.unwrap();
            if !p.window().is_visible() {
                return;
            }
            if let Err(e) = p.hide() {
                eprintln!("devmon: popover did not close: {e}");
            }
            hidden_at.set(Some(Instant::now()));
            view.visible.store(
                view.window.unwrap().window().is_visible(),
                Ordering::Relaxed,
            );
        }
    };

    popover.set_can_autostart(autostart::app_exe().is_some());
    popover.set_autostart(autostart::is_enabled());
    let weak = popover.as_weak();
    popover.on_toggle_autostart(move |on| {
        let p = weak.unwrap();
        let error = autostart::set(on).err().unwrap_or_default();
        p.set_autostart(autostart::is_enabled());
        p.set_autostart_error(error.into());
    });
    popover.set_lang_codes(model(i18n::LANGS.iter().map(|l| l.0.to_uppercase().into()).collect()));
    popover.set_lang_names(model(i18n::LANGS.iter().map(|l| l.1.into()).collect()));
    let (v, send) = (view.clone(), tx.clone());
    popover.on_pick_language(move |index| {
        if let Err(e) = i18n::save(index as usize) {
            eprintln!("devmon: language not saved: {e}");
        }
        apply_language(&v.window.unwrap(), &v.popover.unwrap(), &v.tray.unwrap());
        // Подписи групп и размеры собираются в Rust, их пересчитает опрос.
        drop(send.send(Command::Refresh));
    });
    popover.on_dismiss(hide.clone());
    popover.on_quit(|| {
        // Ошибка возможна, только если цикл событий уже завершён.
        let _ = slint::quit_event_loop();
    });
    let on_blur = hide.clone();
    popover.window().on_winit_window_event(move |_, event| {
        if matches!(event, WindowEvent::Focused(false)) {
            on_blur();
        }
        EventResult::Propagate
    });
    let (v, send) = (view.clone(), tx.clone());
    popover.on_open(move |id| {
        hide();
        let w = v.window.unwrap();
        let groups = w.get_groups();
        if let Some(row) = groups.iter().position(|g| g.id == id) {
            let mut group = groups.row_data(row).expect("строка только что найдена");
            group.open = true;
            groups.set_row_data(row, group);
        }
        present(&w, &v, &send);
    });

    let (v, send) = (view.clone(), tx.clone());
    let hide = {
        let p = popover.as_weak();
        move || p.unwrap().invoke_dismiss()
    };
    tray.on_toggle_popover(move || {
        let p = v.popover.unwrap();
        if p.window().is_visible() {
            hide();
            return;
        }
        if hidden_at.get().is_some_and(|t| t.elapsed() < REOPEN_PAUSE) {
            return;
        }
        if let Some(position) = under_menu_bar() {
            p.window().set_position(position);
        }
        present(&p, &v, &send);
    });
}

fn apply_language(window: &MainWindow, popover: &Popover, tray: &Tray) {
    let t = i18n::t();
    let texts = Texts {
        title: t.title.into(),
        used: t.used.into(),
        groups: t.groups.into(),
        counting: t.counting.into(),
        empty: t.empty.into(),
        stop: t.stop.into(),
        cancel: t.cancel.into(),
        monitoring: t.monitoring.into(),
        autostart: t.autostart.into(),
        open: t.open.into(),
        quit: t.quit.into(),
        agents: t.agents.into(),
        projects: t.projects.into(),
        forgotten: t.forgotten.into(),
        tip: t.tip.into(),
        tip_forgotten: t.tip_forgotten.into(),
        procs: t.procs.into(),
    };
    window.global::<L>().set_t(texts.clone());
    popover.global::<L>().set_t(texts.clone());
    tray.global::<L>().set_t(texts);
    popover.set_language(i18n::current() as i32);
}

/// Показывает окно поверх других программ и сразу обновляет данные.
fn present<T: ComponentHandle + 'static>(component: &T, view: &View, tx: &Sender<Command>) {
    if let Err(e) = component.show() {
        eprintln!("devmon: window did not open: {e}");
        return;
    }
    view.visible.store(true, Ordering::Relaxed);
    drop(tx.send(Command::Refresh));
    // При первом показе системное окно создаётся на следующем шаге цикла событий.
    let weak = component.as_weak();
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        if let Some(c) = weak.upgrade() {
            c.window().with_winit_window(|w| w.focus_window());
        }
    });
}

/// Место под строкой меню у курсора: Slint не сообщает, где стоит иконка.
fn under_menu_bar() -> Option<LogicalPosition> {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    // В AppKit ось Y идёт вверх от низа основного экрана, у окон вниз от его верха.
    let primary_height = screens.firstObject()?.frame().size.height;
    let screen = screens.iter().find(|s| {
        let f = s.frame();
        (f.origin.x..=f.origin.x + f.size.width).contains(&mouse.x)
            && (f.origin.y..=f.origin.y + f.size.height).contains(&mouse.y)
    })?;
    let area = screen.visibleFrame();
    let right = area.origin.x + area.size.width - POPOVER_WIDTH - 8.0;
    let x = (mouse.x - POPOVER_WIDTH / 2.0)
        .min(right)
        .max(area.origin.x + 8.0);
    let y = primary_height - (area.origin.y + area.size.height) + 6.0;
    Some(LogicalPosition::new(x as f32, y as f32))
}

fn worker(rx: &Receiver<Command>, view: &View) {
    // Кого остановит следующее подтверждение и как.
    let mut pending: Vec<Target> = Vec::new();
    let mut how = How::Ask;
    refresh(view);
    loop {
        let wait = if view.visible.load(Ordering::Relaxed) {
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
                    how = How::Ask;
                    pending = stop::targets(&snap, &project, std::os::unix::process::parent_id());
                    ask(&view.window, &project, &pending)
                }
                Err(e) => finish(&view.window, e),
            },
            Ok(Command::Stop) => {
                let count = pending.len();
                let result = stop::terminate(std::mem::take(&mut pending), how);
                refresh(view);
                match result {
                    Ok(left) if left.is_empty() => {
                        finish(&view.window, fill(i18n::t().stopped, &[&count]))
                    }
                    Ok(left) if how == How::Ask => {
                        pending = left;
                        how = How::Force;
                        ask_force(&view.window, count, &pending)
                    }
                    Ok(left) => finish(
                        &view.window,
                        fill(i18n::t().still_running, &[&stop::pids(&left)]),
                    ),
                    Err(e) => finish(&view.window, e),
                }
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
    let t = i18n::t();
    let name = split_name(project).0;
    if targets.is_empty() {
        return finish(window, fill(t.nothing_to_stop, &[&name]));
    }
    let mem: u64 = targets.iter().filter_map(|t| t.proc.mem).sum();
    let text = fill(t.ask_text, &[&targets.len(), &size(mem)]);
    show_sheet(window, fill(t.ask_title, &[&name]), text, t.stop, targets)
}

fn ask_force(
    window: &Weak<MainWindow>,
    count: usize,
    left: &[Target],
) -> Result<(), slint::EventLoopError> {
    let t = i18n::t();
    let text = fill(t.force_text, &[&left.len(), &count]);
    show_sheet(window, t.force_title.into(), text, t.force, left)
}

fn show_sheet(
    window: &Weak<MainWindow>,
    title: String,
    text: String,
    action: &'static str,
    targets: &[Target],
) -> Result<(), slint::EventLoopError> {
    let procs: Vec<Proc> = targets
        .iter()
        .map(|t| Proc {
            text: t.proc.label.as_str().into(),
            note: format!("{}, PID {}", age(t.proc.age_secs), t.pid).into(),
            mem: size(t.proc.mem.unwrap_or(0)).into(),
            forgotten: false,
        })
        .collect();
    window.upgrade_in_event_loop(move |w| {
        w.set_busy(false);
        w.set_status("".into());
        w.set_confirm_title(title.into());
        w.set_confirm_text(text.into());
        w.set_confirm_action(action.into());
        w.set_confirm_procs(model(procs));
        // Пока шёл опрос, окно могли закрыть.
        w.set_confirming(w.window().is_visible());
    })
}

fn refresh(view: &View) {
    let data = Snapshot::take().map(|snap| {
        let groups = snap.summary();
        let rows: Vec<GroupData> = groups.iter().map(|g| group_data(&snap, g)).collect();
        (summary(&groups), rows)
    });
    let (popover, tray) = (view.popover.clone(), view.tray.clone());
    // Ошибка значит, что программа завершается.
    let _ = view.window.upgrade_in_event_loop(move |w| {
        let (sum, rows) = match data {
            Ok(data) => data,
            Err(e) => return w.set_status(e.into()),
        };
        let open: HashSet<SharedString> = w
            .get_groups()
            .iter()
            .filter(|g| g.open)
            .map(|g| g.id)
            .collect();
        let groups: Vec<Group> = rows.into_iter().map(|g| g.into_group(&open)).collect();
        let shared = Summary {
            total: sum.total.as_str().into(),
            forgotten: size(sum.by_kind[0]).into(),
            projects: size(sum.by_kind[1]).into(),
            agents: size(sum.by_kind[2]).into(),
            has_forgotten: sum.by_kind[0] > 0,
            pieces: model(sum.pieces),
        };
        if let Some(t) = tray.upgrade() {
            t.set_mem(sum.total.into());
            t.set_has_forgotten(shared.has_forgotten);
        }
        if let Some(p) = popover.upgrade() {
            p.set_summary(shared.clone());
            update(
                &p.get_groups(),
                groups.iter().take(POPOVER_GROUPS).cloned().collect(),
            );
        }
        w.set_summary(shared);
        update(&w.get_groups(), groups);
        w.set_loaded(true);
    });
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// Меняет строки на месте, чтобы каждые 5 секунд не терялись прокрутка и фокус.
fn update(current: &ModelRc<Group>, new: Vec<Group>) {
    let Some(current) = current.as_any().downcast_ref::<VecModel<Group>>() else {
        return;
    };
    while current.row_count() > new.len() {
        current.remove(current.row_count() - 1);
    }
    for (i, group) in new.into_iter().enumerate() {
        if i < current.row_count() {
            current.set_row_data(i, group);
        } else {
            current.push(group);
        }
    }
}

struct SummaryData {
    total: String,
    by_kind: [u64; 3],
    pieces: Vec<Piece>,
}

/// То же, что `Group`, но без модели Slint: её нельзя передавать между потоками.
struct GroupData {
    id: String,
    note: String,
    mem: u64,
    kind: Kind,
    forgotten: bool,
    stoppable: usize,
    procs: Vec<Proc>,
}

impl GroupData {
    fn into_group(self, open: &HashSet<SharedString>) -> Group {
        let (name, path) = split_name(&self.id);
        let id = SharedString::from(self.id.as_str());
        Group {
            name: name.into(),
            path: path.into(),
            note: self.note.into(),
            mem: size(self.mem).into(),
            kind: self.kind,
            forgotten: self.forgotten,
            stoppable: self.stoppable as i32,
            open: open.contains(&id),
            procs: model(self.procs),
            id,
        }
    }
}

const KINDS: [Kind; 3] = [Kind::Forgotten, Kind::Project, Kind::Agent];

/// "~/a/b" делится на "b" и "~/a", "claude in ~/a" на "claude" и "~/a".
fn split_name(id: &str) -> (&str, &str) {
    if let Some(parts) = id.split_once(" in ") {
        return parts;
    }
    match id.rsplit_once('/') {
        Some((path, name)) => (name, path),
        None => (id, ""),
    }
}

/// Полоса памяти: сначала всё забытое, затем проекты, затем ИИ-сессии, внутри вида по убыванию.
fn summary(groups: &[scan::Group]) -> SummaryData {
    let total: u64 = groups.iter().map(|g| g.mem).sum();
    let mut by_kind = [0; 3];
    let mut pieces = Vec::new();
    let mut start = 0.0;
    for (i, kind) in KINDS.into_iter().enumerate() {
        let mut parts: Vec<_> = groups.iter().filter(|g| g.by_kind[i] > 0).collect();
        parts.sort_by_key(|g| std::cmp::Reverse(g.by_kind[i]));
        for g in parts {
            by_kind[i] += g.by_kind[i];
            let share = g.by_kind[i] as f32 / total as f32;
            pieces.push(Piece {
                kind,
                label: split_name(&g.name).0.into(),
                start,
                share,
            });
            start += share;
        }
    }
    SummaryData {
        total: size(total),
        by_kind,
        pieces,
    }
}

fn group_data(snap: &Snapshot, g: &scan::Group) -> GroupData {
    let ports: Vec<_> = g
        .rows
        .iter()
        .flat_map(|(_, r)| &r.ports)
        .map(u16::to_string)
        .collect();
    let t = i18n::t();
    let mut note = Vec::new();
    if g.forgotten > 0 {
        note.push(fill(t.forgotten_note, &[&g.forgotten, &age(g.forgotten_age)]));
    }
    if !ports.is_empty() {
        note.push(fill(t.port, &[&ports.join(", ")]));
    }
    if note.is_empty() {
        note.push(format!("{} {}", t.procs, g.count));
    }
    // Как и в `devmon stop`, останавливать можно только проекты.
    let stoppable = if g.name.starts_with("~/") {
        stop::targets(snap, &g.name, std::os::unix::process::parent_id()).len()
    } else {
        0
    };
    let largest = (0..3)
        .max_by_key(|i| (g.by_kind[*i], std::cmp::Reverse(*i)))
        .unwrap_or(1);
    GroupData {
        id: g.name.clone(),
        note: note.join(", "),
        mem: g.mem,
        kind: KINDS[largest],
        forgotten: g.forgotten > 0,
        stoppable,
        procs: g.rows.iter().map(|(label, r)| proc_row(label, r)).collect(),
    }
}

fn proc_row(label: &str, r: &scan::Row) -> Proc {
    let mut note = age(r.max_age);
    if !r.ports.is_empty() {
        let ports: Vec<_> = r.ports.iter().map(u16::to_string).collect();
        note = format!("{}, {note}", fill(i18n::t().port, &[&ports.join(", ")]));
    }
    Proc {
        text: if r.count > 1 {
            format!("{label} ×{}", r.count)
        } else {
            label.to_string()
        }
        .into(),
        note: note.into(),
        mem: size(r.mem).into(),
        forgotten: r.orphans > 0,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::scan::tests::{Home, proc};

    #[test]
    fn windows_show_kinds_and_offer_stop_only_for_projects() {
        let home = Home::new("ui");
        let app = home.0.join("work/app");
        let procs = HashMap::from([
            (10, proc(1, "node pnpm dev", &app)),
            (11, proc(10, "esbuild", &app)),
            (20, proc(5, "claude", &home.0.join("work"))),
        ]);
        let snap = Snapshot::new(procs, HashMap::new(), Some(HashSet::new()), home.0.clone());
        let groups = snap.summary();

        let sum = summary(&groups);
        assert_eq!(sum.by_kind.map(|m| m >> 20), [2, 0, 1]);
        let labels: Vec<_> = sum.pieces.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, ["app", "claude"]);
        let last = sum.pieces.last().unwrap();
        assert!((last.start + last.share - 1.0).abs() < 0.001);

        let rows: Vec<_> = groups.iter().map(|g| group_data(&snap, g)).collect();
        assert_eq!((rows[0].kind, rows[0].stoppable), (Kind::Forgotten, 2));
        assert_eq!(rows[0].note, "forgotten: 2, up to 1 min");
        assert_eq!((rows[1].kind, rows[1].stoppable), (Kind::Agent, 0));

        assert_eq!(split_name("~/work/app"), ("app", "~/work"));
        assert_eq!(split_name("claude in ~/work"), ("claude", "~/work"));
        assert_eq!(split_name("No project"), ("No project", ""));
        assert!(summary(&[]).pieces.is_empty());
    }
}
