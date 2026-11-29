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

pub use bench::{
    BenchArgs, FrameStats, FrameTimer, PROTOCOL_LABEL_FONT_PX, PROTOCOL_LABEL_MIN_W, PROTOCOL_LOD,
    PROTOCOL_MAX_LABELS, PROTOCOL_PANE, PROTOCOL_ROW_H, PROTOCOL_SEED, PROTOCOL_TREE_HEADER_H,
    PROTOCOL_TREE_W, PROTOCOL_WARMUP_FRAMES, PROTOCOL_WINDOW, Script, Step, parse_args,
    protocol_label_chars, protocol_label_text, protocol_labels, protocol_state,
};
pub use color::cell_color;
pub use layout::{Cell, Layout, Lod, Rect, layout};
pub use rows::{Row, RowModel};
pub use state::{Direction, SpikeState, format_size};
pub use tree::{Category, Kind, NodeId, SortKey, Tree, generate};
