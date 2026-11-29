//! Framework-independent core of the GUI framework spikes.
//!
//! Provides everything the four throwaway prototypes (egui, iced, Slint,
//! GPUI) share except rendering and input: a synthetic file tree in a compact
//! preorder arena ([`tree`]), a virtualized tree-view model ([`rows`]), a
//! squarified treemap layout with hit testing ([`layout`]), cell colours
//! ([`color`]), shared application state ([`state`]) and a scripted benchmark
//! with CLI parsing ([`bench`]). It has no dependencies.

pub mod bench;
pub mod color;
pub mod layout;
mod rng;
pub mod rows;
pub mod state;
pub mod tree;

pub use bench::{BenchArgs, FrameStats, Script, Step, parse_args};
pub use color::cell_color;
pub use layout::{Cell, Layout, Lod, Rect, layout};
pub use rows::{Row, RowModel};
pub use state::{Direction, SpikeState, format_size};
pub use tree::{Category, Kind, NodeId, SortKey, Tree, generate};
