//! Right-click menu manager: lists what Explorer's context menu shows in each situation
//! (any file, pictures, folders, folder background, desktop, drives…) and hides or shows
//! items for the current user only.
//!
//! Where items come from (HKCU and HKLM `Software\Classes`, read separately; the merged HKCR
//! view combines them value by value):
//! - static commands: `<root>\shell\<verb>`
//! - classic shell extensions: `<root>\shellex\ContextMenuHandlers\<name>` (default = CLSID)
//! - Windows 11 app-package extensions: `windows.fileExplorerContextMenus` in AppxManifest.xml
//!
//! How an item is hidden (all per-user, all reversible, all backed up first):
//! - command: `ProgrammaticAccessOnly` value on the HKCU `<root>\shell\<verb>` key. HKCU values
//!   are layered on top of the HKLM key, so the app's own command stays untouched.
//! - extension: its CLSID in HKCU `Shell Extensions\Blocked` (Explorer never loads it).
//! - Windows 11 classic menu: the well-known empty `InprocServer32` override in HKCU.
use crate::{
    backup::{self, Op},
    discovery,
    error::{Error, Result},
    registry::{Hive, Registry, Value},
    shell::IconSource,
};
use std::collections::HashMap;

pub const SITUATIONS: [&str; 12] = [
    "Any file",
    "Pictures",
    "Videos",
    "Music",
    "Text files",
    "Documents",
    "Archives",
    "Other file types",
    "Folders",
    "Folder background",
    "Desktop",
    "Drives",
];
const FILES: usize = 0;
const PICTURES: usize = 1;
const VIDEOS: usize = 2;
const MUSIC: usize = 3;
const TEXT: usize = 4;
const DOCUMENTS: usize = 5;
const ARCHIVES: usize = 6;
const OTHER: usize = 7;
const FOLDERS: usize = 8;
const BACKGROUND: usize = 9;
const DESKTOP: usize = 10;
const DRIVES: usize = 11;

const CLASSES: &str = "Software\\Classes";
pub const BLOCKED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked";
pub const CLASSIC_KEY: &str = "Software\\Classes\\CLSID\\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}";
const PACKAGES: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
const HIDE_VALUE: &str = "ProgrammaticAccessOnly";
const LEGACY_DISABLE: &str = "LegacyDisable";

/// Fixed roots and the situations their items appear in.
const FIXED_ROOTS: [(&str, &[usize]); 7] = [
    ("*", &[FILES]),
    ("AllFilesystemObjects", &[FILES, FOLDERS]),
    ("Directory", &[FOLDERS]),
    ("Folder", &[FOLDERS, DRIVES]),
    ("Drive", &[DRIVES]),
    ("Directory\\Background", &[BACKGROUND, DESKTOP]),
    ("DesktopBackground", &[DESKTOP]),
];

/// Items Explorer itself depends on: hiding them breaks double-click or core commands.
const LOCKED_VERBS: [&str; 8] = ["open", "opennew", "explore", "opennewwindow", "opennewtab", "opennewprocess", "properties", "find"];
const LOCKED_CLSIDS: [(&str, &str); 4] = [
    ("{09799AFB-AD67-11D1-ABCD-00C04FC30936}", "Windows uses it for \"Open with\""),
    ("{D969A300-E7FF-11D0-A93B-00A0C90F2719}", "Windows uses it for the \"New\" menu"),
    ("{FFE2A43C-56B9-4BF5-9A79-CC6D4285608A}", "Photo Viewer also uses it to open pictures"),
    ("{7BA4C740-9E81-11CF-99D3-00AA004AE837}", "Windows uses it for \"Send to\" in other places"),
];
/// Extensions that also provide something besides their menu item.
const SIDE_EFFECTS: [(&str, &str); 2] = [
    ("{F81E9010-6EA4-11CE-A7FF-00AA003CA9F6}", "Hiding it also removes the Sharing tab in folder Properties."),
    ("{596AB062-B4D2-4215-9F74-E9109B0A8153}", "Hiding it also removes the Previous Versions tab in Properties."),
];

/// Readable names for well-known handlers, by key name or CLSID (lowercase).
const FRIENDLY: &[(&str, &str)] = &[
    ("epp", "Scan with Microsoft Defender"),
    ("{09a47860-11b0-4da5-afa5-26d86198a780}", "Scan with Microsoft Defender"),
    ("open with", "Open with"),
    ("openwith", "Open with"),
    ("open with encryptionmenu", "Encrypt / decrypt (EFS)"),
    ("sharing", "Give access to"),
    ("{f81e9010-6ea4-11ce-a7ff-00aa003ca9f6}", "Give access to"),
    ("modernsharing", "Share"),
    ("{e2bf9676-5f8f-435c-97eb-11607a5bedf7}", "Share"),
    ("copyaspathmenu", "Copy as path"),
    ("{f3d06e7c-1e45-4a26-847e-f9fcdee59be0}", "Copy as path"),
    ("sendto", "Send to"),
    ("{596ab062-b4d2-4215-9f74-e9109b0a8153}", "Restore previous versions"),
    ("playto", "Cast to Device"),
    ("{7ad84985-87b4-4a16-be58-8b72a5b390f7}", "Cast to Device"),
    ("shellimagepreview", "Rotate right / Rotate left"),
    ("taskband pin", "Pin to taskbar"),
    ("{90aa3a4e-1cba-4233-b8bb-535773d48449}", "Pin to taskbar"),
    ("start menu pin", "Pin to Start"),
    ("pintostartscreen", "Pin to Start"),
    ("{a2a9545d-a0c2-42b4-9708-a0b2badd77c8}", "Pin to Start"),
    ("library location", "Include in library"),
    ("workfolders", "Work Folders"),
    ("{474c98ee-cf3d-41f5-80e3-4aab0ab04301}", "Always available offline"),
    ("offline files", "Always available offline"),
    ("new", "New"),
    ("compatibility", "Troubleshoot compatibility"),
    ("nvappdesktopcontext", "NVIDIA app"),
    ("nvcpldesktopcontext", "NVIDIA Control Panel"),
    ("desktopslideshow", "Next desktop background"),
    ("enhancedstorageshell", "Enhanced storage (BitLocker To Go)"),
];

/// Built-in verb names Windows labels itself when the key has no text.
const CANONICAL: [(&str, &str); 16] = [
    ("open", "Open"),
    ("opennew", "Open"),
    ("edit", "Edit"),
    ("print", "Print"),
    ("explore", "Explore"),
    ("find", "Search"),
    ("play", "Play"),
    ("preview", "Preview"),
    ("runas", "Run as administrator"),
    ("runasuser", "Run as different user"),
    ("opennewwindow", "Open in new window"),
    ("opennewtab", "Open in new tab"),
    ("opennewprocess", "Open in new process"),
    ("setdesktopwallpaper", "Set as desktop background"),
    ("cmd", "Open command window here"),
    ("powershell", "Open PowerShell window here"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// `root` relative to `Software\Classes` (e.g. `*`, `SystemFileAssociations\.png`).
    Verb { root: String, verb: String },
    /// Normalized `{XXXXXXXX-…}` CLSID.
    Clsid(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    Extension,
    Packaged,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub situation: usize,
    pub label: String,
    pub source: String,
    pub kind: Kind,
    pub hidden: bool,
    /// Some targets hidden, others not (e.g. hidden for .png but not .jpg).
    pub partly_hidden: bool,
    pub locked: Option<&'static str>,
    pub notes: Vec<String>,
    pub places: Vec<String>,
    pub targets: Vec<Target>,
    pub icon: Option<IconSource>,
    pub conditional: bool,
    sort_key: (u8, u8, u16, String),
    target_hidden: Vec<bool>,
}

impl Entry {
    /// Changes that hide (or show) every target of this row.
    pub fn changes(&self, hide: bool) -> Vec<Change> {
        self.targets
            .iter()
            .map(|t| match t {
                Target::Verb { root, verb } => Change::Verb { root: root.clone(), verb: verb.clone(), hide },
                Target::Clsid(c) => Change::Clsid { clsid: c.clone(), hide },
            })
            .collect()
    }
    pub fn uses_clsid(&self) -> bool {
        self.targets.iter().any(|t| matches!(t, Target::Clsid(_)))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// Windows 11 only: whether the classic (full) menu is forced on.
    pub classic: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Verb { root: String, verb: String, hide: bool },
    Clsid { clsid: String, hide: bool },
    Classic(bool),
}

// ------------------------------------------------------------------------------------------
// Scan
// ------------------------------------------------------------------------------------------

fn str_value(reg: &dyn Registry, path: &str, name: &str) -> Option<String> {
    [Hive::CurrentUser, Hive::LocalMachine]
        .into_iter()
        .find_map(|h| reg.get(h, path, name).and_then(|v| v.as_str().map(str::to_owned)))
        .filter(|s| !s.trim().is_empty())
}

fn either_exists(reg: &dyn Registry, path: &str) -> bool {
    reg.exists(Hive::CurrentUser, path) || reg.exists(Hive::LocalMachine, path)
}

fn either_has(reg: &dyn Registry, path: &str, name: &str) -> bool {
    reg.get(Hive::CurrentUser, path, name).is_some() || reg.get(Hive::LocalMachine, path, name).is_some()
}

fn union_subkeys(reg: &dyn Registry, path: &str) -> Vec<String> {
    let mut out = reg.subkeys(Hive::LocalMachine, path);
    for k in reg.subkeys(Hive::CurrentUser, path) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&k)) {
            out.push(k);
        }
    }
    out
}

fn verb_key(root: &str, verb: &str) -> String {
    format!("{CLASSES}\\{root}\\shell\\{verb}")
}

fn hidden_in(reg: &dyn Registry, hive: Hive, path: &str) -> bool {
    reg.get(hive, path, HIDE_VALUE).is_some() || reg.get(hive, path, LEGACY_DISABLE).is_some()
}

pub fn blocked(reg: &dyn Registry, hive: Hive, clsid: &str) -> bool {
    reg.get(hive, BLOCKED, clsid).is_some()
}

/// `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` (braces optional) → uppercase with braces.
pub fn parse_guid(s: &str) -> Option<String> {
    let t = s.trim();
    let t = t.strip_prefix('{').and_then(|r| r.strip_suffix('}')).unwrap_or(t);
    let ok = t.len() == 36
        && t.char_indices().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() });
    ok.then(|| format!("{{{}}}", t.to_ascii_uppercase()))
}

/// Menu text without access-key markers (`&File` → `File`, `&&` → `&`).
fn clean_label(s: &str) -> String {
    s.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().to_owned()
}

/// "PowerRename Shell Extension" → "PowerRename".
fn strip_noise(s: &str) -> String {
    let mut t = s.trim().to_owned();
    for suffix in [" shell extension", " context menu", " contextmenu", " shell ext", " extension", " class"] {
        if t.to_lowercase().ends_with(suffix) {
            t.truncate(t.len() - suffix.len());
        }
    }
    t.trim().to_owned()
}

/// "WindowsTerminal" → "Windows Terminal".
fn split_camel(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase();
        out.push(if c == '_' || c == '.' { ' ' } else { c });
    }
    out.trim().to_owned()
}

fn clsid_name(reg: &dyn Registry, clsid: &str) -> Option<String> {
    str_value(reg, &format!("{CLASSES}\\CLSID\\{clsid}"), "").map(|s| strip_noise(&s)).filter(|s| !s.is_empty())
}

fn clsid_registered(reg: &dyn Registry, clsid: &str) -> bool {
    either_exists(reg, &format!("{CLASSES}\\CLSID\\{clsid}"))
        || reg.exists(Hive::LocalMachine, &format!("SOFTWARE\\Classes\\PackagedCom\\ClassIndex\\{clsid}"))
}

fn friendly(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    FRIENDLY.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

fn perceived_situation(kind: &str) -> usize {
    match kind.to_ascii_lowercase().as_str() {
        "image" => PICTURES,
        "video" => VIDEOS,
        "audio" => MUSIC,
        "text" => TEXT,
        "document" => DOCUMENTS,
        "compressed" => ARCHIVES,
        _ => OTHER,
    }
}

struct Perceived<'a> {
    reg: &'a dyn Registry,
    cache: HashMap<String, usize>,
}

impl Perceived<'_> {
    /// Situation for a `SystemFileAssociations` key name or a packaged ItemType (".png", "image").
    fn situation(&mut self, key: &str) -> usize {
        if !key.starts_with('.') {
            return perceived_situation(key);
        }
        let low = key.to_ascii_lowercase();
        if let Some(s) = self.cache.get(&low) {
            return *s;
        }
        let s = str_value(self.reg, &format!("{CLASSES}\\{key}"), "PerceivedType").map_or(OTHER, |p| perceived_situation(&p));
        self.cache.insert(low, s);
        s
    }
}

fn place(root: &str) -> String {
    match root.to_ascii_lowercase().as_str() {
        "*" => "all files".into(),
        "allfilesystemobjects" => "files and folders".into(),
        "directory" => "folders".into(),
        "folder" => "folders, drives and libraries".into(),
        "drive" => "drives".into(),
        "directory\\background" => "folder background".into(),
        "desktopbackground" => "desktop".into(),
        other => {
            let k = other.strip_prefix("systemfileassociations\\").unwrap_or(other);
            if let Some(kind) = k.strip_prefix("directory.") {
                format!("{kind} folders")
            } else if k.starts_with('.') {
                k.to_owned()
            } else {
                format!("{k} files")
            }
        }
    }
}

/// Parses `"C:\path\app.dll,-12"` or `@%SystemRoot%\system32\shell32.dll,-210` into `(path, index)`.
pub fn parse_icon_location(raw: &str) -> Option<(String, i32)> {
    let s = raw.trim().strip_prefix('@').unwrap_or(raw.trim()).trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        let end_quote = rest.find('"')?;
        let path = rest[..end_quote].trim();
        if path.is_empty() {
            return None;
        }
        let after = rest[end_quote + 1..].trim();
        let idx = after.strip_prefix(',').and_then(|n| n.trim().parse::<i32>().ok()).unwrap_or(0);
        return Some((path.to_owned(), idx));
    }
    if let Some(comma) = s.rfind(',') {
        if let Ok(idx) = s[comma + 1..].trim().parse::<i32>() {
            let path = s[..comma].trim();
            if !path.is_empty() {
                return Some((path.to_owned(), idx));
            }
        }
    }
    Some((s.to_owned(), 0))
}

fn clsid_icon(reg: &dyn Registry, clsid: &str) -> Option<IconSource> {
    if let Some(raw) = str_value(reg, &format!("{CLASSES}\\CLSID\\{clsid}\\DefaultIcon"), "") {
        if let Some((path, idx)) = parse_icon_location(&raw) {
            return Some(IconSource::Resource(path, idx));
        }
    }
    if let Some(dll) = str_value(reg, &format!("{CLASSES}\\CLSID\\{clsid}\\InprocServer32"), "") {
        let clean = dll.trim().trim_matches('"');
        let low = clean.to_ascii_lowercase();
        if !clean.is_empty() && !low.contains("\\windows\\system32\\") && !low.contains("\\windows\\syswow64\\") {
            return Some(IconSource::File(clean.to_owned()));
        }
    }
    None
}

fn root_rank(root: &str) -> u16 {
    let low = root.to_ascii_lowercase();
    if low.starts_with("systemfileassociations\\") {
        0
    } else if matches!(low.as_str(), "directory" | "drive" | "desktopbackground") {
        1
    } else if low == "folder" {
        2
    } else if low == "*" {
        3
    } else {
        4
    }
}

fn primary_verb_rank(verb_low: &str) -> Option<u16> {
    match verb_low {
        "open" | "opennew" => Some(1),
        "opennewtab" => Some(2),
        "opennewwindow" => Some(3),
        "explore" => Some(4),
        "play" => Some(5),
        "preview" => Some(6),
        "edit" => Some(7),
        "print" => Some(8),
        "runas" => Some(9),
        "runasuser" => Some(10),
        "find" => Some(11),
        "setdesktopwallpaper" => Some(12),
        _ => None,
    }
}

fn builtin_secondary_rank(label_low: &str) -> Option<u16> {
    match label_low {
        "open with" => Some(1),
        "share" => Some(2),
        "scan with microsoft defender" => Some(3),
        "give access to" => Some(4),
        "restore previous versions" => Some(5),
        "include in library" => Some(6),
        "pin to start" => Some(7),
        "pin to taskbar" => Some(8),
        "cast to device" => Some(9),
        "always available offline" => Some(10),
        "encrypt / decrypt (efs)" | "encryption" => Some(11),
        "copy as path" => Some(12),
        "send to" => Some(13),
        "new" => Some(14),
        _ => None,
    }
}

/// One menu item in one place, before rows are grouped.
struct Raw {
    situations: Vec<usize>,
    key: String,
    label: String,
    source: String,
    kind: Kind,
    hidden: bool,
    locked: Option<&'static str>,
    notes: Vec<String>,
    place: String,
    target: Target,
    icon: Option<IconSource>,
    conditional: bool,
    sort_key: (u8, u8, u16, String),
}

fn wallpaper_type(reg: &dyn Registry) -> Option<u32> {
    match reg.get(Hive::CurrentUser, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Wallpapers", "BackgroundType") {
        Some(Value::Dword(n)) => Some(n),
        _ => None,
    }
}

fn stickers_enabled(reg: &dyn Registry) -> bool {
    matches!(
        reg.get(Hive::LocalMachine, "SOFTWARE\\Microsoft\\PolicyManager\\current\\device\\Stickers", "EnableStickers"),
        Some(Value::Dword(1))
    )
}

fn scan_verbs(reg: &dyn Registry, root: &str, situations: &[usize], out: &mut Vec<Raw>, indirect: &dyn Fn(&str) -> String) {
    let default_verb = str_value(reg, &format!("{CLASSES}\\{root}\\shell"), "")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    for verb in union_subkeys(reg, &format!("{CLASSES}\\{root}\\shell")) {
        let low = verb.to_lowercase();
        if low == "printto" {
            continue; // drag-and-drop target, never in the menu
        }
        let path = verb_key(root, &verb);
        if hidden_in(reg, Hive::LocalMachine, &path) {
            continue; // hidden by Windows or the app itself, for every user
        }
        let actionable = either_exists(reg, &format!("{path}\\command"))
            || either_exists(reg, &format!("{path}\\DropTarget"))
            || ["ExplorerCommandHandler", "DelegateExecute", "SubCommands", "ExtendedSubCommandsKey"].iter().any(|n| either_has(reg, &path, n));
        if !actionable {
            continue; // nothing to run: Explorer doesn't show it
        }
        let mut label = String::new();
        for name in ["MUIVerb", ""] {
            if let Some(s) = str_value(reg, &path, name) {
                label = clean_label(&indirect(&s));
                if !label.is_empty() {
                    break;
                }
            }
        }
        let handler_clsid = str_value(reg, &path, "ExplorerCommandHandler").and_then(|c| parse_guid(&c));
        if label.is_empty() {
            label = handler_clsid
                .as_deref()
                .and_then(|c| clsid_name(reg, c))
                .or_else(|| CANONICAL.iter().find(|(k, _)| *k == low).map(|(_, v)| (*v).to_owned()))
                .unwrap_or_else(|| split_camel(&verb));
        }
        if label.starts_with('.') && !label.contains(' ') {
            label = split_camel(&label);
        }
        let icon = str_value(reg, &path, "Icon")
            .and_then(|raw| parse_icon_location(&raw))
            .map(|(p, idx)| IconSource::Resource(p, idx))
            .or_else(|| {
                str_value(reg, &format!("{path}\\command"), "")
                    .and_then(|cmd| discovery::parse_command_exe(&cmd))
                    .map(IconSource::File)
            })
            .or_else(|| handler_clsid.as_deref().and_then(|c| clsid_icon(reg, c)));
        let extended = either_has(reg, &path, "Extended");
        let applies_to = either_has(reg, &path, "AppliesTo");
        let specialized_dir = root.to_ascii_lowercase().starts_with("systemfileassociations\\directory.");
        let conditional = extended
            || applies_to
            || specialized_dir
            || (low == "editstickers" && !stickers_enabled(reg))
            || ((low == ".spotlightlearnmore" || low == ".spotlightnextimage") && wallpaper_type(reg) != Some(3));
        let position = str_value(reg, &path, "Position").map(|p| p.trim().to_ascii_lowercase());
        let mut notes = Vec::new();
        if extended {
            notes.push("Only with Shift+right-click".to_owned());
        }
        if applies_to {
            notes.push("Only in some cases".to_owned());
        }
        let label_low = label.to_lowercase();
        let sort_key = if extended || applies_to || specialized_dir {
            (5, 0, root_rank(root), label_low)
        } else if !default_verb.is_empty() && low == default_verb {
            (0, 0, 0, label_low)
        } else if let Some(rank) = primary_verb_rank(&low) {
            (0, 0, rank, label_low)
        } else if position.as_deref() == Some("top") {
            (1, 0, root_rank(root), label_low)
        } else if position.as_deref() == Some("bottom") {
            (4, 0, root_rank(root), label_low)
        } else if let Some(rank) = builtin_secondary_rank(&label_low) {
            (3, 1, rank, label_low)
        } else {
            (2, 0, root_rank(root), label_low)
        };
        let machine = reg.exists(Hive::LocalMachine, &path);
        out.push(Raw {
            situations: situations.to_vec(),
            key: format!("v:{low}"),
            label,
            source: format!("Command \"{verb}\"{}", if machine { "" } else { ", your account only" }),
            kind: Kind::Command,
            hidden: hidden_in(reg, Hive::CurrentUser, &path),
            locked: LOCKED_VERBS.contains(&low.as_str()).then_some("Explorer needs this command"),
            notes,
            place: place(root),
            target: Target::Verb { root: root.to_owned(), verb },
            icon,
            conditional,
            sort_key,
        });
    }
}

fn clsid_flags(clsid: &str) -> (Option<&'static str>, Vec<String>) {
    let locked = LOCKED_CLSIDS.iter().find(|(c, _)| c.eq_ignore_ascii_case(clsid)).map(|(_, r)| *r);
    let notes = SIDE_EFFECTS.iter().filter(|(c, _)| c.eq_ignore_ascii_case(clsid)).map(|(_, n)| (*n).to_owned()).collect();
    (locked, notes)
}

fn scan_handlers(reg: &dyn Registry, root: &str, situations: &[usize], out: &mut Vec<Raw>) {
    let base = format!("{CLASSES}\\{root}\\shellex\\ContextMenuHandlers");
    for name in union_subkeys(reg, &base) {
        let path = format!("{base}\\{name}");
        let Some(clsid) = str_value(reg, &path, "").and_then(|v| parse_guid(&v)).or_else(|| parse_guid(&name)) else {
            continue; // disabled the old way ("-{…}") or broken
        };
        if blocked(reg, Hive::LocalMachine, &clsid) || !clsid_registered(reg, &clsid) {
            continue;
        }
        let label = friendly(&name)
            .or_else(|| friendly(&clsid))
            .map(str::to_owned)
            .or_else(|| clsid_name(reg, &clsid).map(|n| split_camel_if_single(&n)))
            .unwrap_or_else(|| split_camel(&name));
        let (locked, notes) = clsid_flags(&clsid);
        let name_low = name.to_ascii_lowercase();
        let conditional = (name_low == "desktopslideshow" && wallpaper_type(reg) != Some(2))
            || matches!(
                name_low.as_str(),
                "workfolders"
                    | "offline files"
                    | "encryptionmenu"
                    | "open with encryptionmenu"
                    | "enhancedstorageshell"
                    | "compatibility"
            )
            || [
                "{474C98EE-CF3D-41F5-80E3-4AAB0AB04301}",
                "{D6791A63-E7E2-4FEE-BF52-5DED8E86E9B8}",
                "{FBEB8A05-BEEE-4442-804E-409D6C4515E9}",
            ]
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&clsid));
        let label_low = label.to_lowercase();
        let sort_key = if let Some(rank) = builtin_secondary_rank(&label_low) {
            (3, 1, rank, label_low)
        } else {
            (3, 0, root_rank(root), label_low)
        };
        out.push(Raw {
            situations: situations.to_vec(),
            key: format!("c:{clsid}"),
            label,
            source: format!("Shell extension \"{name}\""),
            kind: Kind::Extension,
            hidden: blocked(reg, Hive::CurrentUser, &clsid),
            locked,
            notes,
            place: place(root),
            target: Target::Clsid(clsid.clone()),
            icon: clsid_icon(reg, &clsid),
            conditional,
            sort_key,
        });
    }
}

/// "PowerRename" stays, "FileLocksmithExt"-style single words get spaces.
fn split_camel_if_single(s: &str) -> String {
    if s.contains(' ') { s.to_owned() } else { split_camel(s) }
}

/// (ItemType, CLSID) pairs of a package manifest's `windows.fileExplorerContextMenus`.
pub fn parse_manifest(xml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("windows.fileExplorerContextMenus") {
        let section = &rest[i..];
        let end = section.find("Extension>").unwrap_or(section.len());
        let body = &section[..end];
        let mut item_type = String::new();
        for tag in body.split('<').skip(1) {
            let tag = tag.split('>').next().unwrap_or_default();
            let name = tag.split_whitespace().next().unwrap_or_default();
            if name.starts_with('/') {
                continue;
            }
            if name.ends_with("ItemType") {
                item_type = attr(tag, "Type").unwrap_or_default();
            } else if name.ends_with("Verb") {
                if let Some(c) = attr(tag, "Clsid").and_then(|c| parse_guid(&c)) {
                    if !item_type.is_empty() && !out.contains(&(item_type.clone(), c.clone())) {
                        out.push((item_type.clone(), c));
                    }
                }
            }
        }
        rest = &section[end.max(1)..];
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let pat = format!(" {name}=\"");
    let i = tag.find(&pat)? + pat.len();
    let j = tag[i..].find('"')?;
    Some(tag[i..i + j].to_owned())
}

fn package_label(reg: &dyn Registry, pkg: &str, indirect: &dyn Fn(&str) -> String) -> String {
    let name = pkg.split('_').next().unwrap_or(pkg);
    let display = reg.string(Hive::CurrentUser, &format!("{PACKAGES}\\{pkg}"), "DisplayName").unwrap_or_default();
    let resolved = if let Some(res) = display.strip_prefix("ms-resource:") {
        let uri = if res.starts_with("//") {
            format!("ms-resource:{res}")
        } else if res.contains('/') {
            format!("ms-resource://{name}/{}", res.trim_start_matches('/'))
        } else {
            format!("ms-resource://{name}/Resources/{res}")
        };
        indirect(&format!("@{{{pkg}?{uri}}}"))
    } else {
        display
    };
    let label = strip_noise(&resolved);
    if !label.is_empty() && !label.contains("ms-resource") {
        return label;
    }
    split_camel(name.rsplit('.').next().unwrap_or(name))
}

/// Extracts the first `<Application Id="...">` from an AppxManifest.xml.
pub fn parse_manifest_app_id(xml: &str) -> Option<String> {
    for tag in xml.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or_default();
        let name = tag.split_whitespace().next().unwrap_or_default();
        if name.eq_ignore_ascii_case("Application") {
            if let Some(id) = attr(tag, "Id") {
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn package_family(pkg: &str) -> Option<String> {
    let parts: Vec<&str> = pkg.split('_').collect();
    if parts.len() >= 5 {
        Some(format!("{}_{}", parts[0], parts[parts.len() - 1]))
    } else {
        None
    }
}

fn scan_packages(reg: &dyn Registry, perceived: &mut Perceived, out: &mut Vec<Raw>, manifest: &dyn Fn(&str, &str) -> Option<String>, indirect: &dyn Fn(&str) -> String) {
    for pkg in reg.subkeys(Hive::CurrentUser, PACKAGES) {
        let root = reg.string(Hive::CurrentUser, &format!("{PACKAGES}\\{pkg}"), "PackageRootFolder").unwrap_or_default();
        let Some(xml) = manifest(&pkg, &root) else { continue };
        let items = parse_manifest(&xml);
        if items.is_empty() {
            continue;
        }
        let label = package_label(reg, &pkg, indirect);
        let aumid_icon = package_family(&pkg)
            .zip(parse_manifest_app_id(&xml))
            .map(|(fam, app_id)| IconSource::Aumid(format!("{fam}!{app_id}")));
        for (ty, clsid) in items {
            if blocked(reg, Hive::LocalMachine, &clsid) {
                continue;
            }
            let situations: Vec<usize> = match ty.to_ascii_lowercase().as_str() {
                "*" => vec![FILES],
                "directory" => vec![FOLDERS],
                "folder" => vec![FOLDERS, DRIVES],
                "drive" => vec![DRIVES],
                "directory\\background" => vec![BACKGROUND, DESKTOP],
                t if t.starts_with('.') => vec![perceived.situation(&ty)],
                _ => continue,
            };
            let (locked, notes) = clsid_flags(&clsid);
            let icon = clsid_icon(reg, &clsid).or_else(|| aumid_icon.clone());
            let sort_key = (1, 1, 0, label.to_lowercase());
            out.push(Raw {
                situations,
                key: format!("c:{clsid}"),
                label: label.clone(),
                source: format!("Windows 11 menu item from the {} app package", pkg.split('_').next().unwrap_or(&pkg)),
                kind: Kind::Packaged,
                hidden: blocked(reg, Hive::CurrentUser, &clsid),
                locked,
                notes,
                place: place(&ty),
                target: Target::Clsid(clsid),
                icon,
                conditional: false,
                sort_key,
            });
        }
    }
}

fn windows_build(reg: &dyn Registry) -> u32 {
    reg.string(Hive::LocalMachine, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuild")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

pub fn classic_on(reg: &dyn Registry) -> bool {
    reg.exists(Hive::CurrentUser, &format!("{CLASSIC_KEY}\\InprocServer32"))
}

/// Words that say nothing about what an item does, for duplicate detection.
const NOISE_WORDS: [&str; 10] = ["shell", "extension", "ext", "context", "menu", "powertoys", "microsoft", "handler", "class", "with"];

/// What a label says once vendor and plumbing words are dropped, spaces ignored:
/// "File Locksmith Shell Extension" and "PowerToys FileLocksmith" both give "filelocksmith".
fn essence(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty() && !NOISE_WORDS.contains(&w.as_str()))
        .collect()
}

/// Reads every context-menu item for the current user. `manifest(package, root_folder)` returns
/// a package's AppxManifest.xml; `indirect` resolves "@dll,-id" / ms-resource strings.
pub fn scan(reg: &dyn Registry, manifest: &dyn Fn(&str, &str) -> Option<String>, indirect: &dyn Fn(&str) -> String) -> Scan {
    let mut raw = Vec::new();
    for (root, situations) in FIXED_ROOTS {
        scan_verbs(reg, root, situations, &mut raw, indirect);
        scan_handlers(reg, root, situations, &mut raw);
    }
    let mut perceived = Perceived { reg, cache: HashMap::new() };
    for key in union_subkeys(reg, &format!("{CLASSES}\\SystemFileAssociations")) {
        let root = format!("SystemFileAssociations\\{key}");
        if key.contains('\\') || key.is_empty() {
            continue;
        }
        let situation = [if key.to_ascii_lowercase().starts_with("directory.") { FOLDERS } else { perceived.situation(&key) }];
        scan_verbs(reg, &root, &situation, &mut raw, indirect);
        scan_handlers(reg, &root, &situation, &mut raw);
    }
    scan_packages(reg, &mut perceived, &mut raw, manifest, indirect);

    // Group: one row per (situation, command name / CLSID).
    let mut entries: Vec<Entry> = Vec::new();
    let mut index: HashMap<(usize, String), usize> = HashMap::new();
    for r in raw {
        for &s in &r.situations {
            let i = *index.entry((s, r.key.clone())).or_insert_with(|| {
                entries.push(Entry {
                    situation: s,
                    label: r.label.clone(),
                    source: r.source.clone(),
                    kind: r.kind,
                    hidden: false,
                    partly_hidden: false,
                    locked: None,
                    notes: Vec::new(),
                    places: Vec::new(),
                    targets: Vec::new(),
                    icon: r.icon.clone(),
                    conditional: r.conditional,
                    sort_key: r.sort_key.clone(),
                    target_hidden: Vec::new(),
                });
                entries.len() - 1
            });
            let e = &mut entries[i];
            e.conditional = e.conditional && r.conditional;
            if e.icon.is_none() {
                e.icon = r.icon.clone();
            }
            if r.sort_key < e.sort_key {
                e.sort_key = r.sort_key.clone();
            }
            if !e.places.contains(&r.place) {
                e.places.push(r.place.clone());
            }
            if !e.targets.contains(&r.target) {
                e.targets.push(r.target.clone());
                e.target_hidden.push(r.hidden);
            }
            e.locked = e.locked.or(r.locked);
            for n in &r.notes {
                if !e.notes.contains(n) {
                    e.notes.push(n.clone());
                }
            }
        }
    }
    for e in &mut entries {
        e.hidden = !e.target_hidden.is_empty() && e.target_hidden.iter().all(|h| *h);
        e.partly_hidden = !e.hidden && e.target_hidden.iter().any(|h| *h);
        if e.partly_hidden {
            e.notes.push("Hidden in some places only".into());
        }
    }
    // The same tool registered twice, as a classic item and as a Windows 11 package item
    // (PowerToys, Notepad++…): both show in the full menu. Flag both.
    let toks: Vec<String> = entries.iter().map(|e| essence(&e.label)).collect();
    let mut dup_notes: Vec<Vec<String>> = vec![Vec::new(); entries.len()];
    for i in 0..entries.len() {
        for j in 0..entries.len() {
            let one_packaged = (entries[i].kind == Kind::Packaged) != (entries[j].kind == Kind::Packaged);
            if i != j && one_packaged && entries[i].situation == entries[j].situation && !toks[i].is_empty() && toks[i] == toks[j] {
                dup_notes[i].push(format!("Probably shown twice: also listed as \"{}\"", entries[j].label));
            }
        }
    }
    for (e, notes) in entries.iter_mut().zip(dup_notes) {
        if let Some(n) = notes.into_iter().next() {
            e.notes.push(n);
        }
    }
    entries.sort_by(|a, b| a.situation.cmp(&b.situation).then_with(|| a.sort_key.cmp(&b.sort_key)));
    let classic = (windows_build(reg) >= 22000).then(|| classic_on(reg));
    Scan { entries, classic }
}

/// Real manifest reader: the package's root folder first, then `Program Files\WindowsApps`.
pub fn read_manifest(pkg: &str, root: &str) -> Option<String> {
    if pkg.is_empty() || pkg.contains(['\\', '/']) || pkg.contains("..") {
        return None;
    }
    let mut paths = Vec::new();
    if !root.is_empty() {
        paths.push(std::path::PathBuf::from(root).join("AppxManifest.xml"));
    }
    let pf = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_else(|_| "C:\\Program Files".into());
    paths.push(std::path::PathBuf::from(pf).join("WindowsApps").join(pkg).join("AppxManifest.xml"));
    paths.into_iter().find_map(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned())
}

// ------------------------------------------------------------------------------------------
// Changes
// ------------------------------------------------------------------------------------------

/// The `.reg` backup of everything `apply` may touch.
pub fn backup_ops(reg: &dyn Registry, changes: &[Change]) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    for c in changes {
        match c {
            Change::Verb { root, verb, .. } => {
                let k = verb_key(root, verb);
                if reg.exists(Hive::CurrentUser, &k) {
                    ops.push(backup::snapshot_value(reg, Hive::CurrentUser, &k, HIDE_VALUE)?);
                    ops.push(backup::snapshot_value(reg, Hive::CurrentUser, &k, LEGACY_DISABLE)?);
                } else {
                    ops.extend(backup::snapshot_tree(reg, Hive::CurrentUser, &k)?);
                }
            }
            Change::Clsid { clsid, .. } => ops.push(backup::snapshot_value(reg, Hive::CurrentUser, BLOCKED, clsid)?),
            Change::Classic(_) => ops.extend(backup::snapshot_tree(reg, Hive::CurrentUser, CLASSIC_KEY)?),
        }
    }
    let mut unique: Vec<Op> = Vec::new();
    for op in ops {
        if !unique.contains(&op) {
            unique.push(op);
        }
    }
    Ok(unique)
}

pub fn apply(reg: &dyn Registry, changes: &[Change]) -> Result<()> {
    for c in changes {
        match c {
            Change::Verb { root, verb, hide } => {
                if root.is_empty() || verb.is_empty() || verb.contains('\\') {
                    return Err(Error::Invalid(format!("Bad menu command: {root}\\{verb}")));
                }
                let k = verb_key(root, verb);
                if *hide {
                    reg.set(Hive::CurrentUser, &k, HIDE_VALUE, &Value::Sz(String::new()))?;
                } else {
                    reg.delete_value(Hive::CurrentUser, &k, HIDE_VALUE)?;
                    reg.delete_value(Hive::CurrentUser, &k, LEGACY_DISABLE)?;
                    // Remove the per-user key again if hiding was all it was for.
                    if reg.exists(Hive::CurrentUser, &k) && reg.values(Hive::CurrentUser, &k).is_empty() && reg.subkeys(Hive::CurrentUser, &k).is_empty() {
                        reg.delete_tree(Hive::CurrentUser, &k)?;
                    }
                }
            }
            Change::Clsid { clsid, hide } => {
                let Some(clsid) = parse_guid(clsid) else {
                    return Err(Error::Invalid(format!("Bad extension id: {clsid}")));
                };
                if *hide {
                    reg.set(Hive::CurrentUser, BLOCKED, &clsid, &Value::Sz(String::new()))?;
                } else {
                    reg.delete_value(Hive::CurrentUser, BLOCKED, &clsid)?;
                }
            }
            Change::Classic(on) => {
                if *on {
                    reg.set(Hive::CurrentUser, &format!("{CLASSIC_KEY}\\InprocServer32"), "", &Value::Sz(String::new()))?;
                } else {
                    reg.delete_tree(Hive::CurrentUser, CLASSIC_KEY)?;
                }
            }
        }
    }
    Ok(())
}

/// Changes whose result doesn't read back as intended.
pub fn verify(reg: &dyn Registry, changes: &[Change]) -> Vec<Change> {
    changes
        .iter()
        .filter(|c| match c {
            Change::Verb { root, verb, hide } => hidden_in(reg, Hive::CurrentUser, &verb_key(root, verb)) != *hide,
            Change::Clsid { clsid, hide } => blocked(reg, Hive::CurrentUser, clsid) != *hide,
            Change::Classic(on) => classic_on(reg) != *on,
        })
        .cloned()
        .collect()
}

/// Restarts Explorer so extension and classic-menu changes take effect.
pub fn restart_explorer() -> std::result::Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const NO_WINDOW: u32 = 0x0800_0000;
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let running = || {
        Command::new(format!("{sys}\\System32\\tasklist.exe"))
            .args(["/fi", "imagename eq explorer.exe", "/nh"])
            .creation_flags(NO_WINDOW)
            .stdin(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("explorer.exe"))
            .unwrap_or(false)
    };
    Command::new(format!("{sys}\\System32\\taskkill.exe"))
        .args(["/f", "/im", "explorer.exe"])
        .creation_flags(NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Couldn't stop Explorer: {e}"))?;
    // Windows normally restarts the shell by itself; start it if it didn't.
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if running() {
            return Ok(());
        }
    }
    Command::new(format!("{sys}\\explorer.exe")).spawn().map(|_| ()).map_err(|e| format!("Couldn't start Explorer again: {e}. Press Ctrl+Shift+Esc, then File > Run new task > explorer."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::MemRegistry;

    const CU: Hive = Hive::CurrentUser;
    const LM: Hive = Hive::LocalMachine;

    fn sz(s: &str) -> Value {
        Value::Sz(s.into())
    }

    fn seeded() -> MemRegistry {
        let r = MemRegistry::new();
        r.seed(LM, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuild", sz("26100"));
        // Notepad++ static command for all files.
        r.seed(LM, "Software\\Classes\\*\\shell\\ANotepad++64", "", sz("Edit with Notepad++"));
        r.seed(LM, "Software\\Classes\\*\\shell\\ANotepad++64\\command", "", sz("notepad++.exe \"%1\""));
        // VS Code, per-user only, Shift-only.
        r.seed(CU, "Software\\Classes\\*\\shell\\VSCode", "", sz("Open w&ith Code"));
        r.seed(CU, "Software\\Classes\\*\\shell\\VSCode", "Extended", sz(""));
        r.seed(CU, "Software\\Classes\\*\\shell\\VSCode\\command", "", sz("code.exe \"%1\""));
        // Hidden by Windows: not listed.
        r.seed(LM, "Software\\Classes\\*\\shell\\removeproperties", "ProgrammaticAccessOnly", sz(""));
        r.seed(LM, "Software\\Classes\\*\\shell\\removeproperties\\command", "", sz("x"));
        // Orphan: no command.
        r.seed(LM, "Software\\Classes\\*\\shell\\ghost", "", sz("Ghost"));
        // Handlers.
        r.seed(LM, "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\EPP", "", sz("{09A47860-11B0-4DA5-AFA5-26D86198A780}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{09A47860-11B0-4DA5-AFA5-26D86198A780}", "", sz(""));
        r.seed(LM, "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\Open With", "", sz("{09799AFB-AD67-11d1-ABCD-00C04FC30936}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{09799AFB-AD67-11d1-ABCD-00C04FC30936}", "", sz("Open With"));
        r.seed(LM, "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\Missing", "", sz("{11111111-2222-3333-4444-555555555555}"));
        r.seed(CU, "Software\\Classes\\AllFilesystemObjects\\shellex\\ContextMenuHandlers\\FileLocksmithExt", "", sz("{84D68575-E186-46AD-B0CB-BAEB45EE29C0}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{84D68575-E186-46AD-B0CB-BAEB45EE29C0}", "", sz("File Locksmith Shell Extension"));
        // Pictures: perceived-type key and a per-extension key.
        r.seed(LM, "Software\\Classes\\.png", "PerceivedType", sz("image"));
        r.seed(CU, "Software\\Classes\\.jpg", "PerceivedType", sz("image"));
        r.seed(LM, "Software\\Classes\\SystemFileAssociations\\image\\shell\\edit\\command", "", sz("mspaint.exe \"%1\""));
        r.seed(LM, "Software\\Classes\\SystemFileAssociations\\.png\\shell\\setdesktopwallpaper", "MUIVerb", sz("@shell32.dll,-1"));
        r.seed(LM, "Software\\Classes\\SystemFileAssociations\\.png\\shell\\setdesktopwallpaper", "ExplorerCommandHandler", sz("{AAAAAAAA-0000-0000-0000-000000000001}"));
        // Folder background.
        r.seed(LM, "Software\\Classes\\Directory\\Background\\shell\\git_shell", "", sz("Open Git &Bash here"));
        r.seed(LM, "Software\\Classes\\Directory\\Background\\shell\\git_shell\\command", "", sz("git-bash.exe"));
        // Packages.
        r.seed(CU, &format!("{PACKAGES}\\Microsoft.PowerToys.FileLocksmithContextMenu_1.0_neutral__x"), "DisplayName", sz("PowerToys FileLocksmith Context Menu"));
        r.seed(CU, &format!("{PACKAGES}\\Microsoft.Windows.Photos_1_x64__y"), "DisplayName", sz("ms-resource:AppStoreName"));
        r.seed(CU, &format!("{PACKAGES}\\Some.App_1_x64__z"), "DisplayName", sz("Some App"));
        r
    }

    fn manifest(pkg: &str, _root: &str) -> Option<String> {
        if pkg.starts_with("Microsoft.PowerToys.FileLocksmith") {
            return Some(r#"<Package><Extensions><desktop4:Extension Category="windows.fileExplorerContextMenus"><desktop4:FileExplorerContextMenus>
                <desktop5:ItemType Type="Directory"><desktop5:Verb Id="FileLocksmithCommand" Clsid="AAF1E27D-4976-49C2-8895-AAFA743C0A7E" /></desktop5:ItemType>
                <desktop5:ItemType Type="*"><desktop5:Verb Id="FileLocksmithCommand" Clsid="AAF1E27D-4976-49C2-8895-AAFA743C0A7E" /></desktop5:ItemType>
                </desktop4:FileExplorerContextMenus></desktop4:Extension></Extensions></Package>"#.into());
        }
        if pkg.starts_with("Microsoft.Windows.Photos") {
            return Some(r#"<desktop4:Extension Category="windows.fileExplorerContextMenus"><desktop4:FileExplorerContextMenus>
                <desktop5:ItemType Type=".png"><desktop5:Verb Id="AShellEdit" Clsid="BFE0E2A4-C70C-4AD7-AC3D-10D1ECEBB5B4"/></desktop5:ItemType>
                <desktop5:ItemType Type=".jpg"><desktop5:Verb Id="AShellEdit" Clsid="BFE0E2A4-C70C-4AD7-AC3D-10D1ECEBB5B4"/></desktop5:ItemType>
                </desktop4:FileExplorerContextMenus></desktop4:Extension>"#.into());
        }
        Some("<Package><Applications/></Package>".into())
    }

    fn indirect(s: &str) -> String {
        match s {
            "@shell32.dll,-1" => "Set as desktop &background".into(),
            s if s.contains("Photos") => "Photos".into(),
            s if s.starts_with('@') => String::new(),
            s => s.into(),
        }
    }

    fn find<'a>(s: &'a Scan, situation: usize, label: &str) -> Option<&'a Entry> {
        s.entries.iter().find(|e| e.situation == situation && e.label == label)
    }

    #[test]
    fn scan_lists_items_per_situation() {
        let r = seeded();
        let s = scan(&r, &manifest, &indirect);
        let npp = find(&s, FILES, "Edit with Notepad++").expect("notepad++");
        assert_eq!(npp.kind, Kind::Command);
        let code = find(&s, FILES, "Open with Code").expect("vscode, & stripped");
        assert!(code.notes.iter().any(|n| n.contains("Shift")));
        assert!(code.source.contains("your account only"));
        assert!(s.entries.iter().all(|e| !e.label.contains("Ghost") && !e.label.to_lowercase().contains("removeproperties")));
        assert!(find(&s, FILES, "Scan with Microsoft Defender").is_some());
        assert!(find(&s, FILES, "Open with").unwrap().locked.is_some());
        assert!(!s.entries.iter().any(|e| e.targets.contains(&Target::Clsid("{11111111-2222-3333-4444-555555555555}".into()))), "unregistered CLSID skipped");
        // AllFilesystemObjects shows on files and folders.
        assert!(find(&s, FILES, "File Locksmith").is_some());
        assert!(find(&s, FOLDERS, "File Locksmith").is_some());
        // Pictures: perceived type + per-extension + packaged, merged per row.
        assert!(find(&s, PICTURES, "Edit").is_some());
        assert!(find(&s, PICTURES, "Set as desktop background").is_some());
        let photos = find(&s, PICTURES, "Photos").expect("photos package");
        assert_eq!(photos.kind, Kind::Packaged);
        assert_eq!(photos.places, vec![".png".to_string(), ".jpg".to_string()]);
        // Directory\Background appears on the desktop as well.
        assert!(find(&s, BACKGROUND, "Open Git Bash here").is_some());
        assert!(find(&s, DESKTOP, "Open Git Bash here").is_some());
        assert_eq!(s.classic, Some(false));
    }

    #[test]
    fn duplicates_are_flagged() {
        let r = seeded();
        let s = scan(&r, &manifest, &indirect);
        let classic = find(&s, FILES, "File Locksmith").unwrap();
        let modern = find(&s, FILES, "PowerToys FileLocksmith").unwrap();
        assert!(classic.notes.iter().any(|n| n.contains("shown twice")), "{:?}", classic.notes);
        assert!(modern.notes.iter().any(|n| n.contains("shown twice")));
        assert!(!find(&s, FILES, "Edit with Notepad++").unwrap().notes.iter().any(|n| n.contains("twice")));
    }

    #[test]
    fn hide_and_show_command_round_trip() {
        let r = seeded();
        let s = scan(&r, &manifest, &indirect);
        let npp = find(&s, FILES, "Edit with Notepad++").unwrap().clone();
        let hide = npp.changes(true);
        let ops = backup_ops(&r, &hide).unwrap();
        apply(&r, &hide).unwrap();
        assert!(verify(&r, &hide).is_empty());
        // HKLM untouched; the per-user layer carries only the hide marker.
        assert!(r.get(LM, "Software\\Classes\\*\\shell\\ANotepad++64", HIDE_VALUE).is_none());
        assert!(r.string(LM, "Software\\Classes\\*\\shell\\ANotepad++64\\command", "").is_some());
        let s2 = scan(&r, &manifest, &indirect);
        assert!(find(&s2, FILES, "Edit with Notepad++").unwrap().hidden);
        // Undo via the backup removes the per-user key again.
        crate::backup::restore(&r, &ops, "S-1-5-21-1").unwrap();
        assert!(!r.exists(CU, "Software\\Classes\\*\\shell\\ANotepad++64"));
        // Show after hide also leaves no per-user key behind.
        apply(&r, &hide).unwrap();
        let show = npp.changes(false);
        apply(&r, &show).unwrap();
        assert!(verify(&r, &show).is_empty());
        assert!(!r.exists(CU, "Software\\Classes\\*\\shell\\ANotepad++64"));
    }

    #[test]
    fn hiding_a_user_command_keeps_its_definition() {
        let r = seeded();
        let s = scan(&r, &manifest, &indirect);
        let code = find(&s, FILES, "Open with Code").unwrap().clone();
        let ops = backup_ops(&r, &code.changes(true)).unwrap();
        apply(&r, &code.changes(true)).unwrap();
        apply(&r, &code.changes(false)).unwrap();
        assert!(r.string(CU, "Software\\Classes\\*\\shell\\VSCode\\command", "").is_some());
        assert!(r.get(CU, "Software\\Classes\\*\\shell\\VSCode", "Extended").is_some());
        apply(&r, &code.changes(true)).unwrap();
        crate::backup::restore(&r, &ops, "S-1-5-21-1").unwrap();
        assert!(!hidden_in(&r, CU, "Software\\Classes\\*\\shell\\VSCode"));
        assert!(r.string(CU, "Software\\Classes\\*\\shell\\VSCode\\command", "").is_some());
    }

    #[test]
    fn hide_extension_uses_blocked_list_and_restores() {
        let r = seeded();
        let s = scan(&r, &manifest, &indirect);
        let epp = find(&s, FILES, "Scan with Microsoft Defender").unwrap().clone();
        let ops = backup_ops(&r, &epp.changes(true)).unwrap();
        apply(&r, &epp.changes(true)).unwrap();
        assert!(blocked(&r, CU, "{09A47860-11B0-4DA5-AFA5-26D86198A780}"));
        assert!(find(&scan(&r, &manifest, &indirect), FILES, "Scan with Microsoft Defender").unwrap().hidden);
        crate::backup::restore(&r, &ops, "S-1-5-21-1").unwrap();
        assert!(!blocked(&r, CU, "{09A47860-11B0-4DA5-AFA5-26D86198A780}"));
        // Blocked machine-wide: not offered at all.
        r.seed(LM, BLOCKED, "{09A47860-11B0-4DA5-AFA5-26D86198A780}", sz(""));
        assert!(find(&scan(&r, &manifest, &indirect), FILES, "Scan with Microsoft Defender").is_none());
    }

    #[test]
    fn partly_hidden_rows() {
        let r = seeded();
        r.seed(LM, "Software\\Classes\\SystemFileAssociations\\.png\\shell\\edit\\command", "", sz("x"));
        r.seed(CU, "Software\\Classes\\SystemFileAssociations\\.png\\shell\\edit", HIDE_VALUE, sz(""));
        let s = scan(&r, &manifest, &indirect);
        let edit = find(&s, PICTURES, "Edit").unwrap();
        assert_eq!(edit.targets.len(), 2);
        assert!(!edit.hidden && edit.partly_hidden);
    }

    #[test]
    fn classic_menu_toggle_round_trip() {
        let r = seeded();
        let on = [Change::Classic(true)];
        let ops = backup_ops(&r, &on).unwrap();
        apply(&r, &on).unwrap();
        assert!(classic_on(&r) && verify(&r, &on).is_empty());
        assert_eq!(scan(&r, &manifest, &indirect).classic, Some(true));
        crate::backup::restore(&r, &ops, "S-1-5-21-1").unwrap();
        assert!(!r.exists(CU, CLASSIC_KEY));
        r.seed(LM, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuild", sz("19045"));
        assert_eq!(scan(&r, &manifest, &indirect).classic, None);
    }

    #[test]
    fn writes_stay_inside_the_allowlist() {
        let r = seeded();
        assert!(apply(&r, &[Change::Verb { root: "batfile".into(), verb: "open".into(), hide: true }]).is_err());
        assert!(apply(&r, &[Change::Verb { root: "*".into(), verb: "a\\command".into(), hide: true }]).is_err());
        assert!(apply(&r, &[Change::Clsid { clsid: "not-a-guid".into(), hide: true }]).is_err());
    }

    #[test]
    fn manifest_parsing_and_helpers() {
        let items = parse_manifest(&manifest("Microsoft.PowerToys.FileLocksmithContextMenu_1", "").unwrap());
        assert_eq!(items, vec![
            ("Directory".to_string(), "{AAF1E27D-4976-49C2-8895-AAFA743C0A7E}".to_string()),
            ("*".to_string(), "{AAF1E27D-4976-49C2-8895-AAFA743C0A7E}".to_string()),
        ]);
        assert!(parse_manifest("<Package/>").is_empty());
        assert_eq!(parse_guid("aaf1e27d-4976-49c2-8895-aafa743c0a7e").as_deref(), Some("{AAF1E27D-4976-49C2-8895-AAFA743C0A7E}"));
        assert!(parse_guid("-{AAF1E27D-4976-49C2-8895-AAFA743C0A7E}").is_none());
        assert_eq!(clean_label("Save && E&xit"), "Save & Exit");
        assert_eq!(essence("PowerRename Shell Extension"), essence("PowerToys PowerRename Context Menu"));
        assert_eq!(essence("File Locksmith"), essence("PowerToys FileLocksmith"));
        assert_eq!(essence("Notepad++ Context menu"), essence("Notepad++"));
        assert_ne!(essence("Open command window here"), essence("Open PowerShell window here"));
        assert_ne!(essence("Convert video"), essence("Convert video (2)"));
        assert_eq!(split_camel("WindowsTerminal"), "Windows Terminal");
        assert_eq!(split_camel("3D Print"), "3D Print");
        assert_eq!(parse_icon_location("\"%SystemRoot%\\system32\\shell32.dll\",-210"), Some(("%SystemRoot%\\system32\\shell32.dll".to_owned(), -210)));
        assert_eq!(parse_icon_location("@C:\\app\\foo.exe"), Some(("C:\\app\\foo.exe".to_owned(), 0)));
        assert_eq!(parse_manifest_app_id("<Package><Applications><Application Id=\"App\" Executable=\"foo.exe\"/></Applications></Package>").as_deref(), Some("App"));
    }

    #[test]
    fn icons_and_explorer_order_for_folders() {
        let r = MemRegistry::new();
        r.seed(LM, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuild", sz("26100"));
        // Core verbs
        r.seed(LM, "Software\\Classes\\Folder\\shell\\open\\command", "", sz("explorer.exe"));
        r.seed(LM, "Software\\Classes\\Folder\\shell\\opennewtab\\command", "", sz("explorer.exe"));
        r.seed(LM, "Software\\Classes\\Folder\\shell\\opennewwindow\\command", "", sz("explorer.exe"));
        r.seed(LM, "Software\\Classes\\Folder\\shell\\opennewprocess", "Extended", sz(""));
        r.seed(LM, "Software\\Classes\\Folder\\shell\\opennewprocess\\command", "", sz("explorer.exe"));
        // Static third-party command with Icon
        r.seed(LM, "Software\\Classes\\Directory\\shell\\Notula", "", sz("Open /w Notula"));
        r.seed(LM, "Software\\Classes\\Directory\\shell\\Notula", "Icon", sz("C:\\Notula\\notula.exe,0"));
        r.seed(LM, "Software\\Classes\\Directory\\shell\\Notula\\command", "", sz("\"C:\\Notula\\notula.exe\" \"%1\""));
        // Built-in extensions
        r.seed(LM, "Software\\Classes\\Folder\\shellex\\ContextMenuHandlers\\Library Location", "", sz("{3DAD6C5D-2167-4CAE-9914-F99E41C12CFA}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{3DAD6C5D-2167-4CAE-9914-F99E41C12CFA}", "", sz("Include in library"));
        r.seed(LM, "Software\\Classes\\AllFilesystemObjects\\shellex\\ContextMenuHandlers\\CopyAsPathMenu", "", sz("{F3D06E7C-1E45-4A26-847E-F9FCDEE59BE0}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{F3D06E7C-1E45-4A26-847E-F9FCDEE59BE0}", "", sz("Copy as path"));
        // Packaged Windows 11 item
        r.seed(CU, &format!("{PACKAGES}\\OpenAI.Codex_1.0_x64__abc"), "DisplayName", sz("ChatGPT"));

        let pkg_manifest = |pkg: &str, _root: &str| -> Option<String> {
            if pkg.starts_with("OpenAI.Codex") {
                Some(r#"<Package><Applications><Application Id="App"/></Applications><Extensions><desktop4:Extension Category="windows.fileExplorerContextMenus"><desktop4:FileExplorerContextMenus><desktop5:ItemType Type="Directory"><desktop5:Verb Id="Open" Clsid="12345678-1234-1234-1234-1234567890AB"/></desktop5:ItemType></desktop4:FileExplorerContextMenus></desktop4:Extension></Extensions></Package>"#.into())
            } else {
                None
            }
        };
        let s = scan(&r, &pkg_manifest, &indirect);
        let labels: Vec<&str> = s.entries.iter().filter(|e| e.situation == FOLDERS).map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Open",
                "Open in new tab",
                "Open in new window",
                "ChatGPT",
                "Open /w Notula",
                "Include in library",
                "Copy as path",
                "Open in new process",
            ]
        );
        let notula = find(&s, FOLDERS, "Open /w Notula").unwrap();
        assert_eq!(notula.icon, Some(IconSource::Resource("C:\\Notula\\notula.exe".into(), 0)));
        let chatgpt = find(&s, FOLDERS, "ChatGPT").unwrap();
        assert_eq!(chatgpt.icon, Some(IconSource::Aumid("OpenAI.Codex_abc!App".into())));
    }

    #[test]
    fn conditional_items_are_flagged() {
        let r = MemRegistry::new();
        r.seed(LM, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuild", sz("26100"));
        r.seed(LM, "Software\\Classes\\DesktopBackground\\shell\\EditStickers\\command", "", sz("x"));
        r.seed(LM, "Software\\Classes\\DesktopBackground\\shell\\.SpotlightLearnMore\\command", "", sz("x"));
        r.seed(LM, "Software\\Classes\\DesktopBackground\\shell\\Personalize\\command", "", sz("x"));
        r.seed(CU, "Software\\Classes\\*\\shell\\VSCode", "Extended", sz(""));
        r.seed(CU, "Software\\Classes\\*\\shell\\VSCode\\command", "", sz("code.exe"));
        r.seed(LM, "Software\\Classes\\*\\shell\\UpdateEncryptionSettingsWork", "AppliesTo", sz("System.FileName:=\"*.txt\""));
        r.seed(LM, "Software\\Classes\\*\\shell\\UpdateEncryptionSettingsWork\\command", "", sz("x"));
        r.seed(LM, "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\WorkFolders", "", sz("{97D47D56-3777-49FB-8E8F-90D7E30E1A1E}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{97D47D56-3777-49FB-8E8F-90D7E30E1A1E}", "", sz("Work Folders"));
        r.seed(LM, "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\Offline Files", "", sz("{474C98EE-CF3D-41F5-80E3-4AAB0AB04301}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{474C98EE-CF3D-41F5-80E3-4AAB0AB04301}", "", sz("Always available offline"));
        r.seed(LM, "Software\\Classes\\DesktopBackground\\shellex\\ContextMenuHandlers\\DesktopSlideshow", "", sz("{0BF754AA-C967-445C-AB3D-D8FDA9BAE7EF}"));
        r.seed(LM, "Software\\Classes\\CLSID\\{0BF754AA-C967-445C-AB3D-D8FDA9BAE7EF}", "", sz("Next desktop background"));

        let s = scan(&r, &manifest, &indirect);
        assert!(find(&s, DESKTOP, "Edit Stickers").unwrap().conditional);
        assert!(find(&s, DESKTOP, "Spotlight Learn More").unwrap().conditional);
        assert!(find(&s, DESKTOP, "Next desktop background").unwrap().conditional);
        assert!(!find(&s, DESKTOP, "Personalize").unwrap().conditional);
        assert!(find(&s, FILES, "VSCode").unwrap().conditional);
        assert!(find(&s, FILES, "Update Encryption Settings Work").unwrap().conditional);
        assert!(find(&s, FILES, "Work Folders").unwrap().conditional);
        assert!(find(&s, FILES, "Always available offline").unwrap().conditional);

        // BackgroundType=2 (Slideshow) makes DesktopSlideshow unconditional; BackgroundType=3 makes Spotlight unconditional.
        r.seed(CU, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Wallpapers", "BackgroundType", Value::Dword(2));
        let s2 = scan(&r, &manifest, &indirect);
        assert!(!find(&s2, DESKTOP, "Next desktop background").unwrap().conditional);
        assert!(find(&s2, DESKTOP, "Spotlight Learn More").unwrap().conditional);

        r.seed(CU, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Wallpapers", "BackgroundType", Value::Dword(3));
        let s3 = scan(&r, &manifest, &indirect);
        assert!(!find(&s3, DESKTOP, "Spotlight Learn More").unwrap().conditional);
        assert!(find(&s3, DESKTOP, "Next desktop background").unwrap().conditional);
    }
}
