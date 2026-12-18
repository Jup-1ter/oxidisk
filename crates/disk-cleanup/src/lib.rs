//! Cleanup plans and guards (CLEAN-010, CLEAN-011, CLEAN-040, CLEAN-043,
//! METR-020, METR-021).
//!
//! The crate turns a set of [`Marks`] into a [`Plan`]: one item per mark that
//! survives [`disk_core::selection::normalize`], with the measured size, an
//! estimate of releasable space, warnings and at most one [`Refusal`].
//!
//! [`execute`] runs a plan through the `disk-core` ports: it re-runs the
//! guards, re-verifies the identity of every item, and trashes or removes it.
//! It never falls back from trash to permanent deletion (CLEAN-030) and
//! reports one [`Outcome`] per item (REL-002).
//!
//! For a resolved mark the guards run in this order and the first match wins:
//! scan root, filesystem root, mount point, managed region. A mark that does
//! not resolve in the snapshot is refused as [`Refusal::OutsideTree`].
//!
//! The package table (MAC-004) and the trash filesystem relation (CLEAN-031)
//! live outside this crate, so [`PlanContext`] takes them as documented
//! parameters instead of adding a port or a dependency.

mod execute;
mod marks;
mod plan;

pub use execute::{
    ExecuteContext, FailReason, Outcome, Progress, Report, ReportItem, SkipReason, execute,
};
pub use marks::{MarkStamp, Marks, Reconciled};
pub use plan::{Estimate, Method, Plan, PlanContext, PlanItem, Refusal, Warning, plan};
