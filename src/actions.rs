//! What each button does. Writes run on the worker thread (`run`), results come back to the UI
//! thread (`on_reply`) as toasts with Undo / Open Settings.
use crate::{
    backup,
    defaults::{self, Report, Request, Status},
    logfile,
    registry::Registry,
    shell::{self, AssocStr},
    ui,
    worker::Job,
};
use std::{cell::{Cell, RefCell}, path::PathBuf};

pub enum Action {
    Health,
    Fix(Vec<crate::repair::Issue>),
    ListHistory,
    Apply { req: Request, settings_uri: String },
    Restore { path: PathBuf, undo: bool },
    ScanMenu,
    Menu { changes: Vec<crate::contextmenu::Change>, summary: String },
    RestartExplorer,
}

pub enum Outcome {
    Health(Vec<(crate::repair::Issue, bool)>),
    Fixed { result: Result<String, String>, backup: Option<PathBuf> },
    History(Vec<backup::Entry>),
    Applied { report: Report, app_name: String, settings_uri: String },
    Restored(Result<String, String>),
    Menu(crate::contextmenu::Scan),
    MenuChanged { result: Result<String, String>, backup: Option<PathBuf>, scan: crate::contextmenu::Scan },
    ExplorerRestarted(Result<(), String>),
}

thread_local! {
    static MUTATING: Cell<bool> = const { Cell::new(false) };
    /// Backup created by the most recent change: what the toast's Undo restores.
    static LAST_BACKUP: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static LAST_SETTINGS: RefCell<String> = const { RefCell::new(String::new()) };
    /// Action waiting for the confirm dialog.
    static PENDING: RefCell<Option<Action>> = const { RefCell::new(None) };
}

// ------------------------------------------------------------------------------------------
// Worker side
// ------------------------------------------------------------------------------------------

/// Shell's view of the effective handler matches what we wrote.
fn verify(target: &str, prog_id: &str, exe: &str) -> bool {
    let eff_prog = shell::assoc_query(target, AssocStr::ProgId).unwrap_or_default();
    let eff_exe = shell::assoc_query(target, AssocStr::Executable).unwrap_or_default();
    eff_prog.eq_ignore_ascii_case(prog_id) || (!exe.is_empty() && eff_exe.eq_ignore_ascii_case(exe))
}

pub fn run(reg: &dyn Registry, action: Action) -> Outcome {
    match action {
        Action::Health => Outcome::Health(match shell::user_sid() {
            Ok(sid) => crate::repair::scan(reg, &sid, &|p| std::path::Path::new(p).exists(), &shell::expand_env)
                .into_iter()
                .map(|i| {
                    let admin = crate::repair::needs_machine(reg, &i).is_some();
                    (i, admin)
                })
                .collect(),
            Err(_) => Vec::new(),
        }),
        Action::Fix(issues) => {
            let (result, backup) = fix(reg, &issues);
            Outcome::Fixed { result, backup }
        }
        Action::ListHistory => Outcome::History(backup::list(&backup::dir())),
        Action::Apply { req, settings_uri } => {
            let report = match shell::user_sid() {
                Ok(sid) => defaults::apply(reg, &verify, &sid, &req, &shell::file_stamp(), &shell::timestamp(), &backup::dir()),
                Err(e) => Report { results: req.changes.iter().map(|(t, _)| (t.clone(), Status::Failed(format!("Can't read your account SID: {e}")))).collect(), backup: None },
            };
            logfile::write(&format!("APPLY {} -> {:?}", req.app_name, report.results));
            Outcome::Applied { report, app_name: req.app_name, settings_uri }
        }
        Action::Restore { path, undo } => Outcome::Restored(restore(reg, &path, undo)),
        Action::ScanMenu => Outcome::Menu(menu_scan(reg)),
        Action::Menu { changes, summary } => {
            let (result, backup) = menu(reg, &changes, &summary);
            Outcome::MenuChanged { result, backup, scan: menu_scan(reg) }
        }
        Action::RestartExplorer => Outcome::ExplorerRestarted(crate::contextmenu::restart_explorer()),
    }
}

fn menu_scan(reg: &dyn Registry) -> crate::contextmenu::Scan {
    crate::contextmenu::scan(reg, &crate::contextmenu::read_manifest, &shell::load_indirect)
}

/// Backup, hide/show for the current user, then read back.
fn menu(reg: &dyn Registry, changes: &[crate::contextmenu::Change], summary: &str) -> (Result<String, String>, Option<PathBuf>) {
    use crate::contextmenu as cm;
    let ops = match cm::backup_ops(reg, changes) {
        Ok(ops) => ops,
        Err(e) => return (Err(format!("Could not back up the menu settings, so nothing was changed: {e}")), None),
    };
    let path = match backup::save(&backup::dir(), &shell::file_stamp(), &shell::timestamp(), summary, &ops) {
        Ok(p) => p,
        Err(e) => return (Err(format!("Could not save a backup, so nothing was changed: {e}")), None),
    };
    if let Err(e) = cm::apply(reg, changes) {
        return (Err(format!("Menu change stopped: {e}. Undo restores the previous state.")), Some(path));
    }
    crate::shell_notify();
    let failed = cm::verify(reg, changes);
    logfile::write(&format!("MENU {summary}: {} change(s), {} not applied", changes.len(), failed.len()));
    if !failed.is_empty() {
        return (Err(format!("{} of {} changes didn't stick. Undo restores the previous state.", failed.len(), changes.len())), Some(path));
    }
    let needs_restart = changes.iter().any(|c| !matches!(c, cm::Change::Verb { .. }));
    let tail = if needs_restart { " Open menus pick this up after Explorer restarts." } else { "" };
    (Ok(format!("{summary}.{tail}")), Some(path))
}

/// Restores a backup after snapshotting the current state (so the restore is undoable too).
fn restore(reg: &dyn Registry, path: &std::path::Path, undo: bool) -> Result<String, String> {
    let (summary, _, ops) = backup::load(path).map_err(|e| e.to_string())?;
    let machine: Vec<_> = ops.iter().filter(|op| matches!(op, backup::Op::SetValue(crate::registry::Hive::LocalMachine, ..) | backup::Op::Key(crate::registry::Hive::LocalMachine, ..) | backup::Op::DeleteTree(crate::registry::Hive::LocalMachine, ..))).cloned().collect();
    crate::elevated::validate_restore(&machine).map_err(|e| e.to_string())?;
    let sid = shell::user_sid().map_err(|e| e.to_string())?;
    let current = backup::coverage(reg, &ops).map_err(|e| format!("Could not back up the current state, so nothing was restored: {e}"))?;
    backup::save(&backup::dir(), &shell::file_stamp(), &shell::timestamp(), &format!("Before restoring: {summary}"), &current).map_err(|e| format!("Could not back up the current state, so nothing was restored: {e}"))?;
    let machine = backup::restore(reg, &ops, &sid).map_err(|e| e.to_string())?;
    crate::shell_notify();
    if !machine.is_empty() {
        crate::elevated::restore_machine(&machine).map_err(|e| e.to_string())?;
        crate::shell_notify();
    }
    if undo {
        backup::mark_undone(path);
    }
    Ok(if undo { format!("Undone: {summary}") } else { format!("Restored: {summary}") })
}

// ------------------------------------------------------------------------------------------
// UI side
// ------------------------------------------------------------------------------------------

fn join_targets(t: &[String]) -> String {
    match t.len() {
        0 => String::new(),
        1 => t[0].clone(),
        2 => format!("{} and {}", t[0], t[1]),
        n if n <= 4 => format!("{} and {}", t[..n - 1].join(", "), t[n - 1]),
        n => format!("{}, {} and {} more", t[0], t[1], n - 2),
    }
}

pub fn on_reply(reply: crate::worker::Reply) {
    let crate::worker::Reply::Action(outcome) = reply else { return };
    if matches!(&outcome, Outcome::Applied { .. } | Outcome::Fixed { .. } | Outcome::Restored(_) | Outcome::MenuChanged { .. } | Outcome::ExplorerRestarted(_)) {
        MUTATING.with(|busy| busy.set(false));
        if let Some(app) = ui::main_app() { app.set_busy(false); }
    }
    match outcome {
        Outcome::Health(issues) => crate::repair_ui::health_done(issues),
        Outcome::Menu(scan) => crate::contextmenu_ui::loaded(scan),
        Outcome::ExplorerRestarted(r) => match r {
            Ok(()) => ui::toast("Explorer restarted. Right-click menus now show your choices.", 0, false, false),
            Err(e) => ui::toast(&e, 1, false, false),
        },
        Outcome::MenuChanged { result, backup, scan } => {
            LAST_BACKUP.with(|b| *b.borrow_mut() = backup.clone());
            match result {
                Ok(msg) => ui::toast(&msg, 0, backup.is_some(), false),
                Err(e) => ui::toast(&e, 1, backup.is_some(), false),
            }
            crate::contextmenu_ui::loaded(scan);
            crate::repair_ui::history_changed();
        }
        Outcome::History(entries) => crate::repair_ui::history_loaded(entries),
        Outcome::Fixed { result, backup } => {
            LAST_BACKUP.with(|b| *b.borrow_mut() = backup.clone());
            match result {
                Ok(msg) => ui::toast(&msg, 0, backup.is_some(), false),
                Err(e) => ui::toast(&e, 1, backup.is_some(), false),
            }
            crate::repair_ui::run_health();
            crate::repair_ui::history_changed();
            ui::refresh_detail();
        }
        Outcome::Applied { report, app_name, settings_uri } => {
            let pick = |f: fn(&Status) -> bool| report.results.iter().filter(|r| f(&r.1)).map(|r| r.0.clone()).collect::<Vec<_>>();
            let done = pick(|s| *s == Status::Done);
            let protected = pick(|s| matches!(s, Status::Protected(_)));
            let failed: Vec<String> = report.results.iter().filter_map(|r| if let Status::Failed(e) = &r.1 { Some(e.clone()) } else { None }).collect();
            LAST_BACKUP.with(|b| *b.borrow_mut() = report.backup.clone());
            LAST_SETTINGS.with(|s| *s.borrow_mut() = settings_uri);
            let mut text = String::new();
            if !done.is_empty() {
                text.push_str(&format!("{app_name} now opens {}.", join_targets(&done)));
            }
            if !protected.is_empty() {
                text.push_str(&format!(
                    "{}Windows protects {} and kept the old app. Open Settings to choose {app_name} there.",
                    if text.is_empty() { "" } else { " " },
                    join_targets(&protected)
                ));
            }
            if !failed.is_empty() {
                text.push_str(&format!("{}{}", if text.is_empty() { "" } else { " " }, failed[0]));
            }
            let kind = if !done.is_empty() && protected.is_empty() && failed.is_empty() { 0 } else if done.is_empty() && protected.is_empty() { 1 } else { 2 };
            ui::toast(&text, kind, report.backup.is_some(), !protected.is_empty());
            ui::invalidate_extension_icons();
            ui::refresh_detail();
            crate::repair_ui::history_changed();
        }
        Outcome::Restored(r) => {
            match r {
                Ok(msg) => ui::toast(&msg, 0, false, false),
                Err(e) => ui::toast(&format!("Restore stopped: {e}"), 1, false, false),
            }
            LAST_BACKUP.with(|b| *b.borrow_mut() = None);
            crate::contextmenu_ui::refresh_if_visible();
            crate::repair_ui::run_health();
            ui::refresh_detail();
            crate::repair_ui::history_changed();
        }
    }
}

fn blocked() -> bool {
    MUTATING.with(Cell::get) || PENDING.with(|p| p.borrow().is_some())
}

fn begin_mutation() -> bool {
    if blocked() { return false; }
    MUTATING.with(|busy| busy.set(true));
    true
}

pub(crate) fn submit(action: Action, status: &str) {
    if !begin_mutation() { return; }
    if let Some(app) = ui::main_app() {
        app.set_busy(true);
        app.set_status_text(status.into());
    }
    ui::send(Job::Action(action));
}

/// Asks first when a change makes double-click stop *running* scripts/installers.
fn apply_with_confirm(req: Request, settings_uri: String) {
    if blocked() { return; }
    let scripts: Vec<String> = req.changes.iter().map(|c| c.0.clone()).filter(|t| defaults::SCRIPT_TYPES.contains(&t.as_str())).collect();
    let name = req.app_name.clone();
    let action = Action::Apply { req, settings_uri };
    if scripts.is_empty() {
        submit(action, "Applying…");
        return;
    }
    confirm(
        action,
        &format!("Open {} with {name}?", join_targets(&scripts)),
        &format!("Double-clicking {} files will open them in {name} instead of running them. You can undo this from History.", join_targets(&scripts)),
        "Change it",
        false,
    );
}

pub(crate) fn confirm(action: Action, title: &str, text: &str, ok: &str, shield: bool) {
    if blocked() { return; }
    PENDING.with(|p| *p.borrow_mut() = Some(action));
    if let Some(app) = ui::main_app() {
        app.set_confirm_title(title.into());
        app.set_confirm_text(text.into());
        app.set_confirm_ok(ok.into());
        app.set_confirm_shield(shield);
        app.set_confirm_visible(true);
    }
}

/// Deep link to the app's page in Settings when it is registered; generic page otherwise.
pub fn settings_uri(registered: Option<(String, bool)>) -> String {
    match registered {
        Some((name, machine)) if !name.is_empty() => {
            let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            format!("ms-settings:defaultapps?registeredApp{}={enc}", if machine { "Machine" } else { "User" })
        }
        _ => "ms-settings:defaultapps".into(),
    }
}

fn apply_program(all: bool) {
    let Some((key, pairs)) = ui::checked_supports(all) else { return };
    let Some(p) = ui::program(&key) else { return };
    if pairs.is_empty() {
        return;
    }
    let req = Request { app_name: p.name.clone(), exe: p.exe.clone(), changes: pairs };
    apply_with_confirm(req, settings_uri(Some((p.registered_name.clone(), p.registered_machine))));
}

fn set_handler(i: i32) {
    let Some((target, cands)) = ui::current_target() else { return };
    let Some(c) = usize::try_from(i).ok().and_then(|i| cands.get(i)).cloned() else { return };
    if c.is_current {
        return;
    }
    let registered = ui::registered_for(&c.exe, &c.aumid);
    let req = Request { app_name: c.name.clone(), exe: c.exe.clone(), changes: vec![(target, c.prog_id.clone())] };
    apply_with_confirm(req, settings_uri(registered));
}

fn set_handler_all(i: i32) {
    let Some((current_target, cands)) = ui::current_target() else { return };
    let Some(c) = usize::try_from(i).ok().and_then(|i| cands.get(i)).cloned() else { return };
    let changes: Vec<(String, String)> = ui::matched_file_types()
        .into_iter()
        .filter(|ext| !defaults::SYSTEM_TYPES.contains(&ext.as_str()))
        .filter_map(|ext| {
            let pid = ui::prog_id_for_candidate(&c, &ext).or_else(|| {
                (ext == current_target && !c.prog_id.is_empty()).then(|| c.prog_id.clone())
            })?;
            Some((ext, pid))
        })
        .collect();
    if changes.is_empty() {
        ui::toast(&format!("{} doesn't declare any of the matching file types.", c.name), 2, false, false);
        return;
    }
    let registered = ui::registered_for(&c.exe, &c.aumid);
    let req = Request { app_name: c.name.clone(), exe: c.exe.clone(), changes };
    apply_with_confirm(req, settings_uri(registered));
}

fn browse() {
    let Some((target, _)) = ui::current_target() else { return };
    let owner = crate::window::hwnd();
    // The file dialog and PE version lookup run on a dedicated STA thread off the UI thread.
    std::thread::spawn(move || {
        let Some(exe) = shell::browse_exe(owner) else { return };
        if exe.starts_with("\\\\") {
            let _ = slint::invoke_from_event_loop(|| {
                ui::toast("Programs on network shares can't be registered. Copy it to this PC first.", 1, false, false);
            });
            return;
        }
        let (desc, _) = shell::version_info(&exe);
        let name = if desc.is_empty() { std::path::Path::new(&exe).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { desc };
        let _ = slint::invoke_from_event_loop(move || {
            let req = Request { app_name: name, exe: exe.clone(), changes: vec![(target, defaults::applications_prog_id(&exe))] };
            apply_with_confirm(req, settings_uri(None));
        });
    });
}

pub fn wire(app: &ui::AppWindow) {
    app.on_apply_selected(|| apply_program(false));
    app.on_apply_all(|| apply_program(true));
    app.on_set_handler(set_handler);
    app.on_set_handler_all(set_handler_all);
    app.on_browse(browse);
    app.on_open_settings(|| {
        let _ = shell::open_uri("ms-settings:defaultapps");
    });
    app.on_toast_undo_clicked(|| {
        if blocked() { return; }
        if let Some(path) = LAST_BACKUP.with(|b| b.borrow_mut().take()) {
            if let Some(app) = ui::main_app() {
                app.set_toast_visible(false);
            }
            submit(Action::Restore { path, undo: true }, "Undoing…");
        }
    });
    app.on_toast_settings_clicked(|| {
        let uri = LAST_SETTINGS.with(|s| s.borrow().clone());
        let _ = shell::open_uri(if uri.is_empty() { "ms-settings:defaultapps" } else { &uri });
    });
    app.on_confirm_accept(|| {
        if let Some(app) = ui::main_app() {
            app.set_confirm_visible(false);
        }
        if let Some(action) = PENDING.with(|p| p.borrow_mut().take()) {
            let status = match &action {
                Action::Restore { .. } => "Restoring…",
                Action::RestartExplorer => "Restarting Explorer…",
                _ => "Applying…",
            };
            submit(action, status);
        }
    });
    app.on_confirm_cancel(|| {
        PENDING.with(|p| p.borrow_mut().take());
        if let Some(app) = ui::main_app() {
            app.set_confirm_visible(false);
        }
    });
    crate::repair_ui::wire(app);
    crate::contextmenu_ui::wire(app);
}

/// Backup, per-user fixes, then one UAC prompt for any HKLM defaults, then verification.
fn fix(reg: &dyn Registry, issues: &[crate::repair::Issue]) -> (Result<String, String>, Option<PathBuf>) {
    use crate::repair;
    let ops = match repair::backup_ops(reg, issues) {
        Ok(ops) => ops,
        Err(e) => return (Err(format!("Could not back up settings, so nothing was repaired: {e}")), None),
    };
    let targets: Vec<String> = issues.iter().map(|i| i.target.clone()).collect();
    let summary = format!("Repair {}", join_targets(&targets));
    let path = match backup::save(&backup::dir(), &shell::file_stamp(), &shell::timestamp(), &summary, &ops) {
        Ok(p) => p,
        Err(e) => return (Err(format!("Could not save a backup, so nothing was repaired: {e}")), None),
    };
    let machine = match repair::fix_user(reg, issues) {
        Ok(m) => m,
        Err(e) => return (Err(format!("Repair stopped: {e}. Undo restores the previous state.")), Some(path)),
    };
    crate::shell_notify();
    let elevated = crate::elevated::fix_machine(&machine);
    crate::shell_notify();
    let broken: Vec<String> = issues
        .iter()
        .filter_map(|i| repair::known(&i.target).filter(|_| i.fix() == repair::FixKind::RestoreKnown))
        .filter(|k| !repair::verify_known(reg, *k))
        .map(|k| k.ext.to_owned())
        .collect();
    logfile::write(&format!("REPAIR {targets:?}: elevated={elevated:?} still_broken={broken:?}"));
    match elevated {
        Err(e) => (Err(format!("Per-user fixes are done, but the system-wide part wasn't: {e}")), Some(path)),
        Ok(()) if !broken.is_empty() => (Err(format!("{} still doesn't open correctly. Run \"sfc /scannow\" as admin.", join_targets(&broken))), Some(path)),
        Ok(()) => (Ok(format!("Repaired {}.", join_targets(&targets))), Some(path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_machine_restore_stops_before_per_user_changes() {
        use crate::registry::{Hive, MemRegistry, Value};
        let r = MemRegistry::new();
        let key = "Software\\Classes\\.restoretest";
        r.seed(Hive::CurrentUser, key, "", Value::Sz("keep".into()));
        let d = std::env::temp_dir().join(format!("df-restore-preflight-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let path = backup::save(&d, "unsupported", "now", "test", &[
            backup::Op::DeleteTree(Hive::CurrentUser, key.into()),
            backup::Op::SetValue(Hive::LocalMachine, "SOFTWARE\\Classes\\.bat".into(), String::new(), Some(Value::Dword(9))),
        ]).unwrap();
        assert!(restore(&r, &path, true).unwrap_err().contains("original value type"));
        assert_eq!(r.string(Hive::CurrentUser, key, "").as_deref(), Some("keep"));
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn unreadable_repair_snapshot_stops_before_mutation() {
        use crate::{registry::{Hive, MemRegistry, Value}, repair::{Issue, Kind}};
        let r = MemRegistry::new();
        let key = "Software\\Classes\\.bat";
        r.seed(Hive::CurrentUser, key, "", Value::Sz("broken".into()));
        r.read_deny.lock().unwrap().push(key.to_lowercase());
        let (result, backup) = fix(&r, &[Issue { target: ".bat".into(), kind: Kind::NoHandler }]);
        assert!(result.unwrap_err().contains("nothing was repaired"));
        assert!(backup.is_none());
        assert_eq!(r.string(Hive::CurrentUser, key, "").as_deref(), Some("broken"));
    }

    #[test]
    fn mutation_gate_rejects_repeats_and_ignores_background_replies() {
        MUTATING.with(|b| b.set(false));
        PENDING.with(|p| *p.borrow_mut() = None);
        assert!(begin_mutation());
        assert!(!begin_mutation());
        on_reply(crate::worker::Reply::Action(Outcome::History(Vec::new())));
        assert!(!begin_mutation());
        on_reply(crate::worker::Reply::Action(Outcome::Health(Vec::new())));
        assert!(!begin_mutation());
        on_reply(crate::worker::Reply::Action(Outcome::Restored(Err("partial restore".into()))));
        assert!(begin_mutation());
        MUTATING.with(|b| b.set(false));
        PENDING.with(|p| *p.borrow_mut() = Some(Action::Fix(Vec::new())));
        assert!(!begin_mutation());
        PENDING.with(|p| *p.borrow_mut() = None);
    }
}
