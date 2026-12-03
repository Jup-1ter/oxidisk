//! Cleanup plans and guards (CLEAN-010, CLEAN-011, CLEAN-040, CLEAN-043,
//! METR-020, METR-021).
//!
//! The crate turns a set of [`Marks`] into a [`Plan`]: one item per mark that
//! survives [`disk_core::selection::normalize`], with the measured size, an
//! estimate of releasable space, warnings and at most one [`Refusal`]. It
//! contains no destructive code; executing a plan is a later stage.
//!
//! For a resolved mark the guards run in this order and the first match wins:
//! scan root, filesystem root, mount point, managed region. A mark that does
//! not resolve in the snapshot is refused as [`Refusal::OutsideTree`].
//!
//! The package table (MAC-004) and the trash filesystem relation (CLEAN-031)
//! live outside this crate, so [`PlanContext`] takes them as documented
//! parameters instead of adding a port or a dependency.

mod marks;
mod plan;

pub use marks::Marks;
pub use plan::{Estimate, Method, Plan, PlanContext, PlanItem, Refusal, Warning, plan};
