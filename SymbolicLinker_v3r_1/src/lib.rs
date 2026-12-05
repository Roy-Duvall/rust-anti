//! Core logic for the Symbolic Link Creator, a native Rust conversion of
//! `scripts/SymbolicLinker_V2_8.ps1`.
//!
//! The GUI binary (`src/main.rs`) is a thin shell over this library: it collects input,
//! calls [`linker::plan_links`], hands the plan to [`executor::execute_plan`] and renders
//! the resulting [`executor::LinkSummary`]. No filesystem mutation happens in an event
//! handler, which is what makes the behaviour testable.
//!
//! See `build.rs` for why the elevation manifest is attached to the binary target only.

pub mod config;
pub mod elevation;
pub mod error;
pub mod executor;
pub mod linker;
pub mod reparse;
pub mod report;

#[cfg(test)]
mod test_support;

pub use error::AppError;
pub use executor::{execute_plan, LinkSummary};
pub use linker::{LinkMode, LinkPlan, PlanRequest, PlannedAction, SkipReason};
