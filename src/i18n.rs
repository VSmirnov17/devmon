//! Языки интерфейса. Терминал всегда на английском: язык меняется только в `ui::run`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Код, название для меню выбора и строки. Порядок задаёт порядок в меню.
pub static LANGS: [(&str, &str, &T); 6] = [
    ("en", "English", &EN),
    ("ru", "Русский", &RU),
    ("es", "Español", &ES),
    ("de", "Deutsch", &DE),
    ("fr", "Français", &FR),
    ("pt", "Português", &PT),
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn t() -> &'static T {
    LANGS[current()].2
}

pub fn current() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

pub fn set(index: usize) {
    if index < LANGS.len() {
        CURRENT.store(index, Ordering::Relaxed);
    }
}

/// Сохранённый выбор, иначе первый поддерживаемый язык системы, иначе английский.
pub fn load() {
    let saved = file().and_then(|f| std::fs::read_to_string(f).ok());
    let wanted = saved.into_iter().map(|s| s.trim().to_string()).chain(system());
    if let Some(i) = wanted
        .filter_map(|code| LANGS.iter().position(|l| code.starts_with(l.0)))
        .next()
    {
        set(i);
    }
}

pub fn save(index: usize) -> std::io::Result<()> {
    set(index);
    let Some(file) = file() else { return Ok(()) };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, LANGS[current()].0)
}

fn file() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Application Support/devmon/language"))
}

/// Языки из настроек macOS по порядку, например "ru-RU", "en-US".
fn system() -> Vec<String> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: preferredLanguages отдаёт NSArray<NSString>, UTF8String живёт пока жива строка.
    unsafe {
        let list: Retained<AnyObject> = msg_send![class!(NSLocale), preferredLanguages];
        let count: usize = msg_send![&*list, count];
        (0..count)
            .map(|i| {
                let s: *mut AnyObject = msg_send![&*list, objectAtIndex: i];
                let c: *const std::ffi::c_char = msg_send![s, UTF8String];
                std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned()
            })
            .collect()
    }
}

/// Подставляет аргументы вместо `{}` по порядку.
pub fn fill(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    for (i, part) in template.split("{}").enumerate() {
        if i > 0 {
            out.push_str(&args.get(i - 1).map(|a| a.to_string()).unwrap_or_default());
        }
        out.push_str(part);
    }
    out
}

pub struct T {
    pub title: &'static str,
    pub used: &'static str,
    pub groups: &'static str,
    pub counting: &'static str,
    pub empty: &'static str,
    pub stop: &'static str,
    pub cancel: &'static str,
    pub monitoring: &'static str,
    pub autostart: &'static str,
    pub open: &'static str,
    pub quit: &'static str,
    pub agents: &'static str,
    pub projects: &'static str,
    pub forgotten: &'static str,
    pub tip: &'static str,
    pub tip_forgotten: &'static str,
    pub procs: &'static str,
    pub stopping: &'static str,
    pub stopped: &'static str,
    pub still_running: &'static str,
    pub nothing_to_stop: &'static str,
    pub ask_title: &'static str,
    pub ask_text: &'static str,
    pub force_title: &'static str,
    pub force_text: &'static str,
    pub force: &'static str,
    pub forgotten_note: &'static str,
    pub port: &'static str,
    pub no_project: &'static str,
    pub mb: &'static str,
    pub gb: &'static str,
    pub min: &'static str,
    pub hour: &'static str,
    pub day: &'static str,
}

static EN: T = T {
    title: "Processes and AI sessions",
    used: "Used",
    groups: "groups:",
    counting: "Counting memory…",
    empty: "Nothing is running right now.\nStart a dev server or an AI session and it will show up here.",
    stop: "Stop",
    cancel: "Cancel",
    monitoring: "Monitoring active",
    autostart: "Open at login",
    open: "Open DevMon",
    quit: "Quit",
    agents: "AI sessions",
    projects: "Projects",
    forgotten: "Forgotten",
    tip: "devmon: memory of projects and AI sessions",
    tip_forgotten: "devmon: forgotten processes found",
    procs: "processes:",
    stopping: "Stopping…",
    stopped: "Processes stopped: {}",
    still_running: "Still running, PID: {}",
    nothing_to_stop: "{}: nothing left to stop",
    ask_title: "Stop {}?",
    ask_text: "Processes: {}, frees {}. AI sessions, terminals and editors keep running.",
    force_title: "Force quit?",
    force_text: "Not responding: {} of {}. They can be killed right away, but unsaved data will be lost.",
    force: "Force Quit",
    forgotten_note: "forgotten: {}, up to {}",
    port: "port {}",
    no_project: "No project",
    mb: "MB",
    gb: "GB",
    min: "min",
    hour: "h",
    day: "d",
};

static RU: T = T {
    title: "Процессы и ИИ-сессии",
    used: "Занято",
    groups: "групп:",
    counting: "Считаю память…",
    empty: "Сейчас ничего не запущено.\nЗапустите dev-сервер или ИИ-сессию, и они появятся здесь.",
    stop: "Остановить",
    cancel: "Отмена",
    monitoring: "Мониторинг активен",
    autostart: "Запускать при входе в систему",
    open: "Открыть DevMon",
    quit: "Выйти",
    agents: "ИИ-сессии",
    projects: "Проекты",
    forgotten: "Забытые",
    tip: "devmon: память проектов и ИИ-сессий",
    tip_forgotten: "devmon: есть забытые процессы",
    procs: "процессов:",
    stopping: "Останавливаю…",
    stopped: "Остановлено процессов: {}",
    still_running: "Продолжают работать, PID: {}",
    nothing_to_stop: "{}: останавливать уже нечего",
    ask_title: "Остановить {}?",
    ask_text: "Процессов: {}, освободится {}. ИИ-сессии, терминалы и редакторы продолжат работать.",
    force_title: "Завершить принудительно?",
    force_text: "Не реагируют на остановку: {} из {}. Их можно завершить сразу, но несохранённые данные пропадут.",
    force: "Завершить",
    forgotten_note: "забытых: {}, до {}",
    port: "порт {}",
    no_project: "Без проекта",
    mb: "МБ",
    gb: "ГБ",
    min: "мин",
    hour: "ч",
    day: "дн",
};

static ES: T = T {
    title: "Procesos y sesiones de IA",
    used: "En uso",
    groups: "grupos:",
    counting: "Calculando memoria…",
    empty: "No hay nada en ejecución.\nInicia un servidor de desarrollo o una sesión de IA y aparecerá aquí.",
    stop: "Detener",
    cancel: "Cancelar",
    monitoring: "Supervisión activa",
    autostart: "Abrir al iniciar sesión",
    open: "Abrir DevMon",
    quit: "Salir",
    agents: "Sesiones de IA",
    projects: "Proyectos",
    forgotten: "Olvidados",
    tip: "devmon: memoria de proyectos y sesiones de IA",
    tip_forgotten: "devmon: hay procesos olvidados",
    procs: "procesos:",
    stopping: "Deteniendo…",
    stopped: "Procesos detenidos: {}",
    still_running: "Siguen en ejecución, PID: {}",
    nothing_to_stop: "{}: no queda nada que detener",
    ask_title: "¿Detener {}?",
    ask_text: "Procesos: {}, se liberarán {}. Las sesiones de IA, terminales y editores seguirán funcionando.",
    force_title: "¿Forzar cierre?",
    force_text: "No responden: {} de {}. Se pueden cerrar ya, pero se perderán los datos no guardados.",
    force: "Forzar cierre",
    forgotten_note: "olvidados: {}, hasta {}",
    port: "puerto {}",
    no_project: "Sin proyecto",
    mb: "MB",
    gb: "GB",
    min: "min",
    hour: "h",
    day: "d",
};

static DE: T = T {
    title: "Prozesse und KI-Sitzungen",
    used: "Belegt",
    groups: "Gruppen:",
    counting: "Speicher wird gezählt…",
    empty: "Gerade läuft nichts.\nStarte einen Dev-Server oder eine KI-Sitzung, dann erscheint sie hier.",
    stop: "Stoppen",
    cancel: "Abbrechen",
    monitoring: "Überwachung aktiv",
    autostart: "Bei der Anmeldung öffnen",
    open: "DevMon öffnen",
    quit: "Beenden",
    agents: "KI-Sitzungen",
    projects: "Projekte",
    forgotten: "Vergessen",
    tip: "devmon: Speicher von Projekten und KI-Sitzungen",
    tip_forgotten: "devmon: vergessene Prozesse gefunden",
    procs: "Prozesse:",
    stopping: "Wird gestoppt…",
    stopped: "Gestoppte Prozesse: {}",
    still_running: "Laufen weiter, PID: {}",
    nothing_to_stop: "{}: nichts mehr zu stoppen",
    ask_title: "{} stoppen?",
    ask_text: "Prozesse: {}, frei werden {}. KI-Sitzungen, Terminals und Editoren laufen weiter.",
    force_title: "Sofort beenden?",
    force_text: "Reagieren nicht: {} von {}. Sie können sofort beendet werden, aber ungesicherte Daten gehen verloren.",
    force: "Erzwingen",
    forgotten_note: "vergessen: {}, bis {}",
    port: "Port {}",
    no_project: "Ohne Projekt",
    mb: "MB",
    gb: "GB",
    min: "Min.",
    hour: "Std.",
    day: "T.",
};

static FR: T = T {
    title: "Processus et sessions IA",
    used: "Utilisé",
    groups: "groupes :",
    counting: "Calcul de la mémoire…",
    empty: "Rien ne tourne pour l’instant.\nLancez un serveur de dev ou une session IA, et ils apparaîtront ici.",
    stop: "Arrêter",
    cancel: "Annuler",
    monitoring: "Surveillance active",
    autostart: "Ouvrir à la connexion",
    open: "Ouvrir DevMon",
    quit: "Quitter",
    agents: "Sessions IA",
    projects: "Projets",
    forgotten: "Oubliés",
    tip: "devmon : mémoire des projets et sessions IA",
    tip_forgotten: "devmon : processus oubliés détectés",
    procs: "processus :",
    stopping: "Arrêt en cours…",
    stopped: "Processus arrêtés : {}",
    still_running: "Toujours actifs, PID : {}",
    nothing_to_stop: "{} : plus rien à arrêter",
    ask_title: "Arrêter {} ?",
    ask_text: "Processus : {}, {} libérés. Les sessions IA, terminaux et éditeurs continueront de tourner.",
    force_title: "Forcer l’arrêt ?",
    force_text: "Ne répondent pas : {} sur {}. On peut les forcer à quitter, mais les données non enregistrées seront perdues.",
    force: "Forcer",
    forgotten_note: "oubliés : {}, jusqu’à {}",
    port: "port {}",
    no_project: "Sans projet",
    mb: "Mo",
    gb: "Go",
    min: "min",
    hour: "h",
    day: "j",
};

static PT: T = T {
    title: "Processos e sessões de IA",
    used: "Em uso",
    groups: "grupos:",
    counting: "Calculando memória…",
    empty: "Nada em execução agora.\nInicie um servidor de desenvolvimento ou uma sessão de IA e ele aparecerá aqui.",
    stop: "Parar",
    cancel: "Cancelar",
    monitoring: "Monitoramento ativo",
    autostart: "Abrir ao iniciar sessão",
    open: "Abrir DevMon",
    quit: "Sair",
    agents: "Sessões de IA",
    projects: "Projetos",
    forgotten: "Esquecidos",
    tip: "devmon: memória de projetos e sessões de IA",
    tip_forgotten: "devmon: há processos esquecidos",
    procs: "processos:",
    stopping: "Parando…",
    stopped: "Processos parados: {}",
    still_running: "Ainda em execução, PID: {}",
    nothing_to_stop: "{}: nada mais para parar",
    ask_title: "Parar {}?",
    ask_text: "Processos: {}, serão liberados {}. Sessões de IA, terminais e editores continuarão rodando.",
    force_title: "Forçar encerramento?",
    force_text: "Não respondem: {} de {}. Podem ser encerrados agora, mas dados não salvos serão perdidos.",
    force: "Forçar",
    forgotten_note: "esquecidos: {}, até {}",
    port: "porta {}",
    no_project: "Sem projeto",
    mb: "MB",
    gb: "GB",
    min: "min",
    hour: "h",
    day: "d",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_in_order() {
        assert_eq!(fill("{} of {}", &[&1, &"x"]), "1 of x");
        assert_eq!(fill("no args", &[]), "no args");
        // Каждый перевод ждёт столько же аргументов, сколько английский.
        let holes = |t: &T| [t.ask_text, t.force_text, t.forgotten_note].map(|s| s.matches("{}").count());
        for (code, _, t) in &LANGS {
            assert_eq!(holes(t), holes(&EN), "{code}");
        }
    }
}
