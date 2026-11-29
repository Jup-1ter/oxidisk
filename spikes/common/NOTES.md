# spike-common: notes for frontend authors

Read the doc comments in `src/`; these are the non-obvious parts.

- `Cell.depth` is relative to the treemap root. Directory cells have a header strip only when `header_h > 0`; `weight` includes merged siblings for "other" cells (`node: None`).
- `SpikeState::layout(bounds)` rounds bounds to whole pixels and caches; hover/selection never invalidate it. Hit testing uses the same rounded coordinates.
- `select(id)` reveals the node in `rows` (returns its row index for scrolling) and zooms the treemap out until its root contains `id`.
- `bench::Script::step` calls `state.layout(bounds)` itself, so layout time is inside the frame. `done` is true on the last frame: render and record it, then exit. Call `FrameStats::observe(&state)` before `to_json` so cell/row counts are filled.
- `parse_args(env::args().skip(1))`; accepts `--frames N` and `--frames=N`; ignores unknown arguments.
- Measured in release (Linux sandbox): generate 1M nodes 122 ms; layout 1600×1000 1.4 ms, 54 119 cells; hit test 0.12 µs; expand_all 1M rows 4.6 ms; sort by name with 1M rows 58 ms.
- Protocol v2 (round 2): `bench::PROTOCOL_*` constants (pane 1000x900, window 1600x1000, LOD, seed, row/header heights, label limits), `protocol_state(nodes)` (tree + LOD), `protocol_labels`/`protocol_label_text` (the same header labels in every prototype) and `FrameTimer` (`begin` at the start of the frame callback, `end`/`end_at` at the hand-over to the renderer; `work_ms` and `interval_ms` through `FrameStats`, first 10 frames dropped, one JSON via `to_json`).
- `Layout::index_of` is a linear scan over all cells (about 50 us at 55k cells); avoid calling it more than a few times per frame.
