# Plan: Phase 1 step 3 — rewire the GUI onto `symlinker_core`

**Branch:** `feature/v3r2-testable-core`
**Crate:** `SymbolicLinker_v3r_1/` (v3.2.0)
**Source:** `docs/2026-11-25-v3r2-handoff.md` "Next up — Phase 1, step 3"
**Spec:** `docs/superpowers/specs/2026-11-20-symbolic-linker-rust-design.md`

## Global constraints

- Do **not** touch `src/linker.rs`, `src/executor.rs`, `src/config.rs`,
  `src/reparse.rs`, `src/elevation.rs`, `src/error.rs`, `src/lib.rs` logic, or `build.rs`.
  The 46 existing tests must stay green at every step.
- `src/bin` semantics: the GUI binary keeps `test = false` (elevation manifest, os error 740).
  Any behaviour that must be tested therefore lives in `symlinker_core`, never in `main.rs`.
- `winres` must not come back; `cargo test` must keep running unelevated.
- v2.8 message strings are quoted from `scripts/SymbolicLinker_V2_8.ps1` lines 464, 486,
  496, 498, 501, 505, 509. Preserve them byte-for-byte where the summary has an equivalent
  outcome; the spec's anti-goal "must not claim success for partial or failed operations"
  overrides exact wording whenever a run had failures.
- Commands run from `SymbolicLinker_v3r_1/` unless stated.

## Pre-flight: no shared interfaces

Task 1 produces `report` (module + `Severity`/`Report` types). Task 2 consumes it. No other
task pair shares an interface.

---

## Task 1: Add the presentation layer to the core library

**Goal:** every "what title / what text / what icon" decision currently hard-coded in
`main.rs`'s 230-line handler moves into `symlinker_core`, where it is unit-testable.

### Steps

1. **RED.** Create `src/report.rs` containing only `mod tests` with the 11 tests below, plus the
   minimum `use` lines and type stubs needed to compile. Add `pub mod report;` to `src/lib.rs`.
   Run `cargo test`. **Expected:** compile failure naming `Report`/`Severity`/`report`
   (missing types) — that is the RED state for a not-yet-written API; record it.

   Tests (names are the contract):

   | # | Test | Asserts |
   |---|---|---|
   | 1 | `single_file_created_message_matches_v2_8` | title `"Success"`, body `"Symbolic link created successfully!"`, `Info` |
   | 2 | `single_file_replaced_message_matches_v2_8` | title `"Success"`, body `"Symbolic link replaced successfully!"`, `Info` |
   | 3 | `single_file_existing_link_reports_skipped` | title `"Skipped"`, body `"Symbolic link already exists and overwrite is disabled."`, `Info` |
   | 4 | `single_file_regular_file_conflict_matches_v2_8` | title `"Error"`, body `"A regular file already exists at destination.\nCannot overwrite regular files."`, `Warning` |
   | 5 | `single_file_failure_reports_operation_failed` | title `"Operation Failed"`, `Error`, body contains the os error text |
   | 6 | `recursive_heading_matches_v2_8` | body starts `"Recursive symbolic links operation completed!\n\n"` |
   | 7 | `top_level_heading_matches_v2_8` | body starts `"Top-level file symbolic links operation completed!\n\n"` |
   | 8 | `clean_run_reports_success_with_information_icon` | title `"Success"`, `Info` |
   | 9 | `partial_run_never_claims_plain_success` | created > 0 + failures > 0 → title `"Completed With Errors"`, `Warning`, title is not `"Success"` |
   | 10 | `total_failure_reports_operation_failed` | nothing created + failures > 0 → title `"Operation Failed"`, `Error` |
   | 11 | `single_file_junction_is_not_reported_as_replaced` | junction at destination with overwrite on → title `"Skipped"`, body mentions a reparse point, `Warning` (covers B4 in the GUI) |

   Test 5 and 11 construct a `LinkSummary` by hand (`record_failure`/`record_skip` are private —
   build the summary through `Default` + a one-entry `LinkPlan` executed by `execute_plan`, or add
   a `#[cfg(test)]` constructor in `report.rs`'s test module; prefer exercising `execute_plan` so
   the test runs real code).

2. **Verify RED:** `cargo test` output shows the 11 tests failing (or failing to compile) and
   the other 46 untouched.

3. **GREEN.** Implement `src/report.rs`:
   ```rust
   pub enum Severity { Info, Warning, Error }
   pub struct Report { pub title: String, pub body: String, pub severity: Severity }

   impl LinkSummary {
       /// Presentation for the whole run in `mode`.
       pub fn report(&self, mode: LinkMode) -> Report;
   }
   impl AppError {
       /// Title/text for a plan that could not be built.
       pub fn report(&self) -> Report;   // title "Cannot create links", Severity::Error
   }
   ```
   Rules:
   - `LinkMode::File` → the five single-file outcomes (tests 1–5, 11) using the v2.8 strings.
     Fall back to `self.describe(...)` only for a state that cannot occur.
   - `Directory { recursive: true }` → heading `Recursive symbolic links operation completed!`;
     `false` → `Top-level file symbolic links operation completed!`; body = `self.describe(heading)`.
   - severity: no failures → `Info` + `"Success"`; failures with something created →
     `Warning` + `"Completed With Errors"`; failures with nothing created → `Error` +
     `"Operation Failed"`.
   - `describe()` always emits a `Failed: N` line — intended divergence from v2.8 (spec
     anti-goal).

4. **Verify GREEN:** `cargo test` → 57 passed, 0 failed. Then `cargo fmt` and
   `cargo clippy --lib` → clean.

5. **Commit:** `feat: add run presentation layer to the core (TDD, 11 tests)`

---

## Task 2: Rewire `src/main.rs` onto the core

**Goal:** `main.rs` becomes a thin shell — no filesystem mutation, no duplicated
config/elevation/reparse helpers.

### Steps

1. **Delete** (each already covered by lib tests):

   | Symbol | Lines | Replaced by |
   |---|---|---|
   | `is_elevated()` | 33–59 | `symlinker_core::elevation::is_elevated` |
   | `get_config_path()` | 76–84 | `config::templates_path` |
   | `load_saved_templates()` | 86–100 | `config::load_templates` |
   | `save_saved_templates()` | 102–113 | `config::save_templates` |
   | `is_reparse_point()` | 116–123 | `reparse::classify` (via core) |
   | `is_symlink_or_exists()` | 125–127 | `reparse::classify` (via core) |

   Remove now-unused imports `use walkdir::WalkDir;` and `PathBuf` from
   `use std::path::{Path, PathBuf};` (keep `Path` — used by the dialog helpers and the
   template `-> Source` handler). Keep `serde_json` out of `main.rs` entirely.

2. **Rewrite `App::create_symbolic_links()`** (lines 441–674) to:
   ```rust
   let mode = if is_directory { LinkMode::Directory { recursive } } else { LinkMode::File };
   let mut request = PlanRequest::new(Path::new(&src), Path::new(&dst), mode);
   request.overwrite = overwrite;
   request.include_hidden = true;      // matches current WalkDir behaviour; UI toggle is Phase 2
   let report = match plan_links(request) {
       Ok(plan) => execute_plan(&plan).report(mode),
       Err(err) => err.report(),
   };
   show_message(Some(&self.window.handle), &report.title, &report.body, icon_of(report.severity));
   ```
   Add `fn icon_of(severity: Severity) -> u32` mapping Info/Warn/Error →
   `MB_ICONINFORMATION`/`MB_ICONWARNING`/`MB_ICONERROR`.
   Keep the existing trailing-slash trim of `src`/`dst` before building the request.

3. **Template startup (line 826):** replace `let saved_templates = load_saved_templates();`
   with `load_templates()`, falling back to `empty_templates()` plus an error dialog on
   `Err`, and show `LoadedTemplates.warning` via `show_message(.., "Templates Notice", .., MB_ICONWARNING)`
   when present. Index through the loaded value.

4. **`save_all_templates` (line 413):** body becomes `save_templates(&tpls)`; on `Err(e)`
   show `e.to_string()` in the existing "Save Error" dialog.

5. **Elevation gate (line 679):** use `symlinker_core::elevation::is_elevated()` with
   `ELEVATION_ERROR_TITLE` / `ELEVATION_ERROR_TEXT`.

6. **Verify:** `cargo fmt`, `cargo clippy --all-targets`, `cargo test`, then
   `cargo build --release`. **Expected:** tests 57/57, clippy clean (if it flags the existing
   `std::mem::transmute` in the dialog helpers, fix with typed pointer casts — do not
   `#[allow]`), release build succeeds.

7. **Commit:** `refactor: drive the GUI from symlinker_core plan/execute/report`

---

## Task 3: Verification gate for human testing

1. `cargo fmt --check` → clean. `cargo clippy --all-targets -- -D warnings` → clean.
2. `cargo test` → 57 passed.
3. `cargo build --release` → exe produced under `target/release/`.
4. Confirm the release exe still carries the elevation manifest + icon (it is embedded by
   `build.rs`, untouched by this plan).
5. Hand off a short manual checklist (elevated): single file create / replace / skip /
   regular-file conflict / junction present; recursive run into a nested destination;
   destination inside source rejected with a dialog; malformed `templates.json` warning at
   startup; save templates round-trip.
6. **Commit:** none (verification only) — record results in the ledger.

**Review focus:** string parity with v2.8 (tests 1–4, 6, 7), the anti-goal that no failing run
is ever reported as success (tests 9, 10), and that no duplicated helper survives in
`main.rs`.
