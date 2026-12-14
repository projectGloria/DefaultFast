# Changelog

Versions follow the rule in the project brief: minor change -> bump the pre-release counter,
medium change -> beta, major change -> next version number. The version lives only in
`Cargo.toml`.

## 0.1.1-beta.1 — 2026-12-14 — medium
New "Right-click menu" view (`--menu`): lists Explorer's context-menu items per situation (any
file, pictures, videos, music, text, documents, archives, other types, folders, folder background,
desktop, drives), flags items shown twice, and hides/shows them per user (command keys,
`Shell Extensions\Blocked`, Windows 11 full-menu toggle) with .reg backups, Undo and Restart
Explorer. `--diagnose` now lists the scanned menu.

## 0.1.0-beta.9 — 2026-11-23 — minor
Ignore Windows folder metadata (desktop.ini) throughout the repository.

## 0.1.0-beta.8 — 2026-11-19 — minor
Add GitHub Actions installer workflow (`.github/workflows/build-installers.yml`) using Inno Setup
(`installer/defaultfast.iss`) to package `DefaultFast-<version>-windows-x86_64.exe` on `v*` tags
and manual runs, upload the `installers` artifact, publish GitHub Releases, and document releasing
in `README.md`.

## 0.1.0-beta.7 — 2026-11-06 — medium
Fix subtree duplication in backup coverage, multi-line .reg continuations, bare-dot and UTF-8
word-boundary search, custom target persistence, list scrolling/bounds, and window placement;
speed up registry reads, discovery, MD5, History loading, and worker queries while keeping all
disk/registry I/O off the UI thread.

## 0.1.0-beta.6 — 2026-11-02 — medium
Retain recovery backups on rollback failure; reject incomplete registry snapshots and
unsupported machine-value restores before mutation; guard repeated UI actions and refresh
health after Undo/Restore. Add regression coverage for recovery and action serialization.

## 0.1.0-beta.5 — 2026-11-01 — minor
Add AGENTS.md contributor guidelines covering structure, commands, tests, and registry safety.

## 0.1.0-beta.4 — 2026-10-30 — minor
Polish: version tooltip, Enter moves focus into the detail list, Esc returns to search, silent
icon glyphs for screen readers, compact repair/history buttons; README with measured budgets,
manual test plan, measure script, CLAUDE.md.

## 0.1.0-beta.3 — 2026-10-30 — medium
Repair view (known-good table, no-handler / wrong-class / dangling / missing-exe / bad-hash
checks, startup scan), on-demand elevated helper (--elevated-fix / --elevated-set) with UAC
explanation, History view with Undo last change and Restore from backup, --repair launch option.

## 0.1.0-beta.2 — 2026-10-30 — medium
UserChoice writer (legacy hash, pure-Rust MD5, PS-SFTA vectors, live check against this
machine's own keys), .reg backups before every write, Shell verification with per-target
rollback, Settings fallback for UCPD / UserChoiceLatest, Undo toast, Browse, --self-test.

## 0.1.0-beta.1 — 2026-10-30 — medium
Slint UI with custom Windows 11 top bar on a real native frame (Snap Layouts, resize borders,
shadow, rounded corners), grouped fuzzy search with lazy icons, program and file-type/protocol
detail panes, live theme/accent, remembered window placement, startup probe.

## 0.1.0-alpha.1 — 2026-10-30 — major
Start of DefaultFast: registry layer (trait + Win32 + in-memory mock, write allowlist, write
logging), Shell wrappers, two-pass program/file-type/protocol discovery and fuzzy search.
