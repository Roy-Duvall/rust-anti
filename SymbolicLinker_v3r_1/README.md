# SymbolicLinker_v3r_1

Native Rust (v3.2) conversion of `SymbolicLinker_V2_8.ps1`. The GUI is a thin shell over
the tested `symlinker_core` library.

## Features

- **Native Classic Windows GUI**: `native-windows-gui`, with genuine Win32 controls
  (GroupBoxes, Buttons, ComboBoxes, TextInputs, TextBoxes).
- **Embedded Application Manifest**: `<requestedExecutionLevel level="requireAdministrator" />`
  so Windows shows the UAC prompt, plus a programmatic elevation check at startup.
- **Embedded Icon**: `symlnk1.ico` is compiled into the `.exe`.
- **Saved Path Templates (1 - 6)**: uses `%APPDATA%\SymbolicLinkCreator\templates.json`,
  the same file as the PowerShell version. A legacy nine-entry file is truncated to the
  first six on load.
- **Three source modes**: single file (one link in the destination directory, named after
  the source file), top level (one link per direct child file), and recursive (mirrors
  the tree with real directories and file symlinks).
- **Parity with PowerShell v2.8**:
  - Source Type selection (`File` or `Directory`).
  - Native Folder and File browser dialogs (`IFileDialog`).
  - Fast directory traversal using `walkdir`.
  - Reparse-point detection to avoid overwriting non-symlink destination items.
  - Live preview updating on any field change.
  - Automatic template saving on close.
- **Honest reporting**: the result dialog separates created / skipped / failed, groups
  skip reasons, and uses a warning icon for partial failure and an error icon when
  nothing was created.
- **Actionable failures**:
  - `os error 1314` on a UNC destination → administrator rights are required on the
    machine hosting the share; use a local destination if unavailable.
  - `os error 1` on a local destination → the volume cannot hold reparse points; use
    NTFS or ReFS, not exFAT/FAT32.
- **Long-path support**: paths of 260+ characters, including the link *target*, are
  passed to Win32 in extended-length `\\?\` form. This fixes `os error 87` on deeply
  nested source trees.

## Safety Rules

- Existing regular files, directories, junctions, mount points, and cloud placeholders
  are **never** replaced or deleted.
- With overwrite enabled, only existing **symbolic links** are re-pointed.
- The source file or directory is never modified.

## Building and Running

```powershell
cargo build --release
```

Output: `target\release\SymbolicLinker_v3r_1.exe`

Run it normally; Windows UAC elevates it. The manifest and icon are embedded.

## Tests

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The suite has 69 tests. Tests that must create a symbolic link self-skip when the
process cannot (run elevated or with Developer Mode on). The GUI binary sets
`test = false`, because its `requireAdministrator` manifest would make Cargo's test
harness fail with `os error 740`; all logic is in the library instead.

## Requirements

- Windows 10/11 x64.
- Administrator rights or Windows Developer Mode.
- Destination volume must support reparse points (NTFS or ReFS). exFAT/FAT32 cannot
  hold symbolic links; the source volume has no such restriction.
