//! Right-click menu view: UI-thread state and callbacks. Scans and writes run on the worker
//! (`Action::ScanMenu` / `Action::Menu`, see actions.rs).
use crate::{
    actions::{self, Action},
    contextmenu::{Change, Entry, Kind, Scan, SITUATIONS},
    shell::IconSource,
    ui::{self, MenuChip, MenuRow},
    worker::Job,
};
use slint::{ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

thread_local! {
    static SCAN: RefCell<Scan> = RefCell::new(Scan::default());
    static SITUATION: Cell<usize> = const { Cell::new(0) };
    static SHOW_EXTRA: Cell<bool> = const { Cell::new(false) };
    /// Entry index of each visible row.
    static ROWS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static CHIP_MODEL: Rc<VecModel<MenuChip>> = Rc::new(VecModel::default());
}

const VIEW: i32 = 5;

fn rescan() {
    if let Some(app) = ui::main_app() {
        app.set_menu_loading(true);
    }
    ui::send(Job::Action(Action::ScanMenu));
}

/// After an undo/restore: the menu may have changed under the view.
pub fn refresh_if_visible() {
    if ui::main_app().is_some_and(|app| app.get_view() == VIEW) {
        rescan();
    }
}

fn join_places(p: &[String]) -> String {
    match p.len() {
        0 => String::new(),
        1..=4 => p.join(", "),
        n => format!("{}, {}, {} and {} more", p[0], p[1], p[2], n - 3),
    }
}

fn row(e: &Entry) -> (MenuRow, Option<IconSource>) {
    let mut detail = e.source.clone();
    if !e.places.is_empty() {
        detail.push_str(" · for ");
        detail.push_str(&join_places(&e.places));
    }
    (
        MenuRow {
            label: e.label.as_str().into(),
            detail: detail.into(),
            note: e.notes.join(" · ").into(),
            shown: !e.hidden && !e.partly_hidden,
            locked: e.locked.unwrap_or_default().into(),
            kind: match e.kind {
                Kind::Command => 0,
                Kind::Extension => 1,
                Kind::Packaged => 2,
            },
            dup: e.notes.iter().any(|n| n.contains("shown twice")),
            ..Default::default()
        },
        e.icon.clone(),
    )
}

fn visible(e: &Entry, show_extra: bool) -> bool {
    show_extra || !e.conditional || e.hidden || e.partly_hidden
}

fn rebuild() {
    let Some(app) = ui::main_app() else { return };
    let situation = SITUATION.with(Cell::get);
    let show_extra = SHOW_EXTRA.with(Cell::get);
    SCAN.with(|scan| {
        let scan = scan.borrow();
        let chips: Vec<MenuChip> = SITUATIONS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let items = scan.entries.iter().filter(|e| e.situation == i && visible(e, show_extra));
                let (count, hidden) = items.fold((0, 0), |(c, h), e| (c + 1, h + i32::from(e.hidden)));
                MenuChip { name: (*name).into(), count, hidden }
            })
            .collect();
        CHIP_MODEL.with(|m| m.set_vec(chips));
        let idx: Vec<usize> = scan
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.situation == situation && visible(e, show_extra))
            .map(|(i, _)| i)
            .collect();
        ui::set_menu_rows(idx.iter().map(|&i| row(&scan.entries[i])).collect());
        ROWS.with(|r| *r.borrow_mut() = idx);
        app.set_menu_classic(match scan.classic {
            None => -1,
            Some(false) => 0,
            Some(true) => 1,
        });
    });
    app.set_menu_show_extra(show_extra);
    app.set_menu_situation(situation as i32);
}

pub fn loaded(scan: Scan) {
    SCAN.with(|s| *s.borrow_mut() = scan);
    rebuild();
    if let Some(app) = ui::main_app() {
        app.set_menu_loading(false);
    }
}

fn toggle(i: i32) {
    let Ok(i) = usize::try_from(i) else { return };
    let Some(entry) = ROWS.with(|r| r.borrow().get(i).copied()).and_then(|ix| SCAN.with(|s| s.borrow().entries.get(ix).cloned())) else {
        return;
    };
    if let Some(reason) = entry.locked {
        ui::toast(&format!("\"{}\" stays: {reason}.", entry.label), 2, false, false);
        return;
    }
    // Hidden or partly hidden → show everywhere; shown → hide.
    let hide = !entry.hidden && !entry.partly_hidden;
    let summary = format!("{} \"{}\" in the right-click menu", if hide { "Hide" } else { "Show" }, entry.label);
    let changes = entry.changes(hide);
    let others = SCAN.with(|s| {
        s.borrow()
            .entries
            .iter()
            .filter(|e| e.situation != entry.situation && e.targets.iter().any(|t| entry.targets.contains(t)))
            .map(|e| SITUATIONS[e.situation])
            .collect::<Vec<_>>()
    });
    if hide && entry.uses_clsid() && !others.is_empty() {
        let mut places = others;
        places.dedup();
        actions::confirm(
            Action::Menu { changes, summary },
            &format!("Hide \"{}\"?", entry.label),
            &format!(
                "This is a shell extension, so Windows hides it everywhere it appears: also for {}. You can show it again here, or undo from History.",
                places.join(", ")
            ),
            "Hide",
            false,
        );
    } else {
        actions::submit(Action::Menu { changes, summary }, if hide { "Hiding…" } else { "Showing…" });
    }
}

fn toggle_classic() {
    let Some(on) = SCAN.with(|s| s.borrow().classic) else { return };
    let summary = if on { "Use the Windows 11 compact right-click menu" } else { "Use the full right-click menu (no \"Show more options\")" };
    actions::submit(Action::Menu { changes: vec![Change::Classic(!on)], summary: summary.into() }, "Applying…");
}

pub fn wire(app: &ui::AppWindow) {
    CHIP_MODEL.with(|m| app.set_menu_chips(ModelRc::from(m.clone())));
    app.on_show_menu(|| {
        ui::set_view_menu();
        rescan();
    });
    app.on_menu_rescan(rescan);
    app.on_menu_pick(|i| {
        if let Ok(i) = usize::try_from(i) {
            if i < SITUATIONS.len() {
                SITUATION.with(|s| s.set(i));
                rebuild();
            }
        }
    });
    app.on_menu_toggle(toggle);
    app.on_menu_classic_toggle(toggle_classic);
    app.on_menu_extra_toggle(|| {
        SHOW_EXTRA.with(|s| s.set(!s.get()));
        rebuild();
    });
    app.on_menu_restart_explorer(|| {
        actions::confirm(
            Action::RestartExplorer,
            "Restart Explorer?",
            "The taskbar and File Explorer windows close and come back after a few seconds. Programs and files you have open stay open.",
            "Restart",
            false,
        );
    });
}
