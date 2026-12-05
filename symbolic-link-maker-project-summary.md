# Symbolic Link Maker — Project Summary

## Project Information

- Project name: Symbolic Link Maker
- Summary date: December 5, 2026
- Document status: Current
- Implementation status: Working native Rust app (v3.2), shipped from `SymbolicLinker_v3r_1/`

## Overview

Symbolic Link Maker is a Windows utility for creating symbolic links from an existing
file or directory to a chosen destination. It supports single-file, top-level, and
recursive directory modes, validates both paths before touching the file system, never
replaces non-link data, and reports partial failures honestly.

The maintained implementation is a native Win32 GUI written in Rust
(`SymbolicLinker_v3r_1/`), built on a tested `symlinker_core` library. It replaces the
PowerShell v2.8 script (`scripts/SymbolicLinker_V2_8.ps1`) while preserving that
script's message wording where outcomes map, and keeps its `templates.json` format.

## Core Workflow

1. Pick a source type (single file, or a directory in top-level / recursive mode).
2. Enter or browse to the source path, the destination directory, and the destination name.
3. The live preview lists every link that will be created.
4. Click **Create Links**. The app validates, then creates directories and links.
5. The result dialog reports created / skipped / failed counts, groups skip reasons,
   and shows a success, warning (partial), or error icon.

## Implemented Requirements

- Distinguishes source (target) path from link path throughout the UI.
- Supports file and directory targets, and files *and* directories as link sources.
- Handles paths with spaces, unicode, and 260+ characters (extended-length `\\?\` form).
- Detects existing items at the link location via reparse-point classification.
- Never overwrites, replaces, or deletes regular files, directories, junctions, mount
  points, or cloud placeholders; with overwrite enabled, only **symbolic links** are
  re-pointed.
- Leaves source contents unchanged.
- Never reports failure as success: any failure produces a warning or error icon.
- Explains permission, network-share, file-system, and long-path failures in plain
  language rather than exposing raw Win32 codes alone.

## Architecture

| Component | Responsibility |
| --- | --- |
| `symlinker_core::linker` | Validates inputs and builds a `LinkPlan` |
| `symlinker_core::executor` | Executes the plan, classifies existing items, converts long paths |
| `symlinker_core::reparse` | Safe junction / symlink / placeholder detection |
| `symlinker_core::config` | `templates.json` load/save, six-template limit |
| `symlinker_core::report` | Presentation: severity, icons, titles, actionable hints |
| `symlinker_core::elevation` | Administrator check |
| `src/main.rs` | Native GUI wiring only; `test = false` because of the UAC manifest |

All logic lives in the library so it can be tested without elevation. The GUI binary
embeds a `requireAdministrator` manifest and an icon; it re-checks elevation at startup.

## Test Status

- `cargo test` — 69 tests passing.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo fmt --check` — clean.
- Symlink-creating tests self-skip when the test process lacks the symlink privilege;
  junction and path-conversion tests always run.

## Platform and Requirements

- Windows 10/11 x64.
- Administrator rights (UAC prompt) or Windows Developer Mode.
- The **destination** volume must support reparse points: NTFS or ReFS. exFAT and FAT32
  cannot hold symbolic links; the source volume may be exFAT/FAT32.
- A remote SMB/UNC destination also needs administrator rights on the host machine.

## Known Limitations

- **Six saved templates.** v2.8 stored nine; a legacy nine-entry `templates.json` is
  truncated to the first six on load. Fewer than six entries falls back to empty with a
  warning.
- **Hidden files are always included.** A UI toggle is deferred.
- **No drag-and-drop.** Paths are typed or chosen with the native pickers.
- **No automatic cleanup.** Removing a whole mirrored tree is left to the user.
- **Long paths rely on `\\?\` conversion**, because the manifest does not declare
  `longPathAware`. Ordinary-length paths are unaffected.

## Verification Notes

- Long source targets over `MAX_PATH` previously failed with `os error 87`; they now
  succeed because both arguments of `CreateSymbolicLinkW` are converted to extended form.
- A network destination that refuses link creation (`os error 1314`) gets a hint about
  administrator rights on the share host.
- A local destination that cannot hold reparse points (`os error 1`) gets a hint to use
  NTFS or ReFS.

## Open Decisions

| Area | Status |
| --- | --- |
| Hidden-file toggle | Deferred |
| Drag-and-drop input | Deferred |
| Template count | Decided: six |
| Cross-platform support | Out of scope; Windows-only |
