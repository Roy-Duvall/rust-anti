# Symbolic Link Creator

A Windows utility that creates symbolic links from an existing file or directory to a destination path, with validation, conflict handling, and honest result reporting.

## Current implementation: native Rust app (v3.2)

The maintained implementation is the native Win32 GUI in [`SymbolicLinker_v3r_1/`](SymbolicLinker_v3r_1/). It replaces the PowerShell/WinForms workflow while preserving the v2.8 safety behaviour and message wording where the outcomes map.

- **Real Win32 GUI** (`native-windows-gui`) with file/folder pickers, editable templates, and a live preview.
- **Self-elevating**: the embedded `requireAdministrator` manifest triggers UAC; the app also checks elevation at startup.
- **Three source modes**:
  - **Single file** — one link inside the destination directory, named after the source file.
  - **Top level** — one link for each file directly inside the source directory.
  - **Recursive** — mirrors the directory tree using real directories and file symlinks.
- **Never destroys data**: regular files, directories, junctions, mount points, and cloud placeholders are never replaced. With overwrite enabled, only existing **symbolic links** are re-pointed.
- **No false success**: the dialog reports created / skipped / failed counts, groups skip reasons, and uses a warning or error icon whenever anything failed.
- **Six editable saved templates** in `%APPDATA%\SymbolicLinkCreator\templates.json`. Legacy v2.8 nine-entry files are read by keeping the first six entries, so upgrading does not lose saved paths.
- **Actionable diagnostics instead of raw Win32 codes**:
  - A network/UNC destination refused with `os error 1314` explains that link creation requires administrator rights on the machine that hosts the share, and suggests a local destination.
  - A local destination rejected with `ERROR_INVALID_FUNCTION` (`os error 1`) explains that the volume cannot hold reparse points: use **NTFS or ReFS**, not exFAT/FAT32.
- **Long-path support**: paths of 260+ characters (including the link *target*) are passed to Win32 in extended-length `\\?\` form. This fixes the `os error 87` ("The parameter is incorrect") failure on deeply nested source trees.

## Requirements

- Windows 10 or 11 (x64).
- Administrator rights (the manifest prompts for UAC) or Windows Developer Mode.
- The source file or directory must exist, and the destination directory must exist.
- The destination volume must support reparse points: **NTFS or ReFS**. exFAT and FAT32 cannot hold symbolic links, even when the app runs elevated. The source volume has no such restriction.
- For a remote SMB/UNC destination, the account also needs administrator rights **on the machine that hosts the share**; otherwise create the links on a local drive.

## Build

Prerequisites: Rust stable with the MSVC toolchain, plus the Windows SDK (`rc.exe` is used to embed the application manifest and icon).

```powershell
cd SymbolicLinker_v3r_1
cargo build --release
```

The executable is written to:

```
SymbolicLinker_v3r_1\target\release\SymbolicLinker_v3r_1.exe
```

Run it normally; Windows shows the UAC prompt. The icon and manifest are embedded in the executable.

## Tests

```powershell
cd SymbolicLinker_v3r_1
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The suite currently has **69 tests**. Tests that must create a symbolic link self-skip when the process cannot (run them elevated or with Developer Mode enabled), so the suite stays green on a plain developer machine while remaining meaningful in CI. Junction tests always run, because junctions need no privilege.

The GUI binary is deliberately built with `test = false`; its `requireAdministrator` manifest would make Cargo fail to launch a test harness (`os error 740`). All logic lives in the `symlinker_core` library so it can be tested unelevated.

## Legacy PowerShell implementation

`scripts/SymbolicLinker_V2_8.ps1` is kept as the behavioural reference the Rust app matches: message strings, overwrite rules, and the `templates.json` format. `symbolic_link_creator.ps1` is an older prototype and is not the current implementation.

## Repository layout

| Path | Contents |
|---|---|
| `SymbolicLinker_v3r_1/` | The current Rust application (`symlinker_core` library + native GUI binary) |
| `scripts/SymbolicLinker_V2_8.ps1` | PowerShell v2.8 reference implementation |
| `docs/superpowers/specs/` | Binding design spec |
| `docs/superpowers/plans/` | Implementation plans |
| `docs/2026-11-25-v3r1-analysis.md` | Analysis of the original GUI/core split and the bugs it contained |
| `old/`, `bin/` | Historical scripts and build artifacts |

## Documentation

- [`docs/superpowers/specs/2026-11-20-symbolic-linker-rust-design.md`](docs/superpowers/specs/2026-11-20-symbolic-linker-rust-design.md) — design and acceptance criteria.
- [`symbolic-link-maker-project-summary.md`](symbolic-link-maker-project-summary.md) — project status, architecture, and known limitations.
- [`SymbolicLinker_v3r_1/README.md`](SymbolicLinker_v3r_1/README.md) — application-specific notes.

## Notes

`docs/2026-11-25-v3r2-handoff.md` records the state of the `feature/v3r2-testable-core` branch before the GUI was rewired onto the tested core; treat it as history rather than current documentation.
