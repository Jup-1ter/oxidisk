# spike-common: notes for frontend authors

Read the doc comments in `src/`; these are the non-obvious parts.

- `Cell.depth` is relative to the treemap root. Directory cells have a header strip only when `header_h > 0`; `weight` includes merged siblings for "other" cells (`node: None`).
- `SpikeState::layout(bounds)` rounds bounds to whole pixels and caches; hover/selection never invalidate it. Hit testing uses the same rounded coordinates.
- `select(id)` reveals the node in `rows` (returns its row index for scrolling) and zooms the treemap out until its root contains `id`.
- `bench::Script::step` calls `state.layout(bounds)` itself, so layout time is inside the frame. `done` is true on the last frame: render and record it, then exit. Call `FrameStats::observe(&state)` before `to_json` so cell/row counts are filled.
- `parse_args(env::args().skip(1))`; accepts `--frames N` and `--frames=N`; ignores unknown arguments.
- Measured in release (Linux sandbox): generate 1M nodes 122 ms; layout 1600×1000 1.4 ms, 54 119 cells; hit test 0.12 µs; expand_all 1M rows 4.6 ms; sort by name with 1M rows 58 ms.
