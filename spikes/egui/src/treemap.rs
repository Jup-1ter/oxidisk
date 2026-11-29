//! Treemap pane: one `allocate_painter` region, one cached `Mesh` for all cells,
//! cached galleys for the directory header labels.

use common::{
    NodeId, PROTOCOL_LABEL_FONT_PX, PROTOCOL_PANE, Rect as CRect, SpikeState, cell_color,
    protocol_label_text, protocol_labels,
};
use eframe::egui::{
    self, Color32, FontId, Mesh, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, Tooltip, Ui,
    WidgetInfo, vec2,
};
use eframe::egui_wgpu;
use eframe::wgpu;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Slot the frame-end hook writes to (read by the next frame start).
pub type EndSlot = Arc<Mutex<Option<Instant>>>;

/// Mesh of all cells and the header labels, rebuilt only when the layout or
/// the pane origin changes.
pub struct MapMesh {
    layout_runs: u64,
    origin: Pos2,
    mesh: Arc<Mesh>,
    labels: Vec<Shape>,
}

/// What the user did in the treemap this frame.
#[derive(Debug, Default)]
pub struct MapOutput {
    pub select: Option<NodeId>,
    pub zoom_in: bool,
    pub zoom_out: bool,
    /// The pane was clicked (gives it keyboard focus).
    pub clicked: bool,
    /// Size of the pane in points (protocol check).
    pub size: egui::Vec2,
    /// Egui id of the pane widget (focus target).
    pub id: Option<egui::Id>,
}

/// Paint callback used as the "frame handed to the renderer" hook: egui-wgpu
/// calls `finish_prepare` inside `Renderer::update_buffers`, after
/// tessellation and the vertex/index upload, before the render pass is
/// encoded and submitted.
struct FrameEndHook(EndSlot);

impl egui_wgpu::CallbackTrait for FrameEndHook {
    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        _resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(Instant::now());
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        _pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
    }
}

fn to_rect(origin: Pos2, r: CRect) -> Rect {
    Rect::from_min_size(origin + vec2(r.x, r.y), vec2(r.w, r.h))
}

fn color32(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

fn build_mesh(state: &SpikeState, origin: Pos2) -> Arc<Mesh> {
    let Some(layout) = state.cached_layout() else {
        return Arc::new(Mesh::default());
    };
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(layout.cells.len() * 4);
    mesh.reserve_triangles(layout.cells.len() * 2);
    for cell in &layout.cells {
        let mut rect = to_rect(origin, cell.rect);
        // A 0.5 pt inset lets the dark directory colour show as a thin grid line.
        if !cell.is_dir && rect.width() > 3.0 && rect.height() > 3.0 {
            rect = rect.shrink(0.5);
        }
        mesh.add_colored_rect(rect, color32(cell_color(&state.tree, cell, false, false)));
    }
    Arc::new(mesh)
}

/// Header labels laid out once per layout as galley shapes.
fn build_labels(state: &SpikeState, origin: Pos2, painter: &egui::Painter) -> Vec<Shape> {
    let Some(layout) = state.cached_layout() else {
        return Vec::new();
    };
    protocol_labels(layout)
        .into_iter()
        .filter_map(|i| {
            let cell = &layout.cells[i];
            let text = protocol_label_text(state, cell.node?, cell.rect.w);
            let galley = painter.layout_no_wrap(
                text,
                FontId::proportional(PROTOCOL_LABEL_FONT_PX),
                Color32::from_rgb(225, 230, 240),
            );
            let pos = origin + vec2(cell.rect.x + 2.0, cell.rect.y);
            Some(Shape::galley(pos, galley, Color32::PLACEHOLDER))
        })
        .collect()
}

/// Draws the treemap and reports user actions. `scripted` skips pointer
/// hover (the benchmark script sets `state.hovered` itself). `end_slot`
/// (bench mode) receives the frame-end timestamp.
pub fn show(
    ui: &mut Ui,
    state: &mut SpikeState,
    cache: &mut Option<MapMesh>,
    scripted: bool,
    end_slot: Option<&EndSlot>,
) -> MapOutput {
    // Fixed protocol pane; any extra space of the central panel stays empty.
    let size = vec2(PROTOCOL_PANE.w, PROTOCOL_PANE.h);
    let (response, painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let rect = response.rect;
    response.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, "Treemap"));

    state.layout(PROTOCOL_PANE);

    if !scripted {
        match response.hover_pos() {
            Some(p) => {
                state.hover_at(p.x - rect.min.x, p.y - rect.min.y);
            }
            None => state.hovered = None,
        }
    }

    let mut out = MapOutput {
        size: rect.size(),
        id: Some(response.id),
        ..MapOutput::default()
    };
    if response.clicked() || response.double_clicked() {
        out.clicked = true;
        out.select = state.hovered;
    }
    out.zoom_in = response.double_clicked();
    out.zoom_out = response.secondary_clicked();

    // Cells.
    painter.rect_filled(rect, 0.0, Color32::from_gray(18));
    let stale = cache
        .as_ref()
        .is_none_or(|c| c.layout_runs != state.layout_runs || c.origin != rect.min);
    if stale {
        *cache = Some(MapMesh {
            layout_runs: state.layout_runs,
            origin: rect.min,
            mesh: build_mesh(state, rect.min),
            labels: build_labels(state, rect.min, &painter),
        });
    }
    if let Some(c) = cache.as_ref() {
        painter.add(Shape::mesh(Arc::clone(&c.mesh)));
        painter.extend(c.labels.iter().cloned());
    }

    // Hover and selection overlays.
    let Some(layout) = state.cached_layout() else {
        return out;
    };
    let tree = &state.tree;
    let overlay = |node: NodeId, hovered: bool, selected: bool| {
        let cell = layout.index_of(node).map(|i| &layout.cells[i])?;
        let r = to_rect(rect.min, cell.rect);
        let fill = color32(cell_color(tree, cell, hovered, selected));
        if cell.is_dir {
            if cell.header_h > 0.0 {
                let header = Rect::from_min_size(r.min, vec2(r.width(), cell.header_h));
                painter.rect_filled(header, 0.0, fill);
            }
            painter.rect_stroke(r, 0.0, Stroke::new(2.0, fill), StrokeKind::Inside);
        } else {
            painter.rect_filled(r, 0.0, fill);
        }
        Some(r)
    };
    if let Some(sel) = state.selected {
        overlay(sel, false, true);
    }
    let hovered_rect = state.hovered.and_then(|h| overlay(h, true, false));

    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            0.0,
            Stroke::new(2.0, ui.visuals().selection.bg_fill),
            StrokeKind::Inside,
        );
    }

    // Tooltip: at the pointer, or at the cell centre for the scripted hover.
    if let (Some(h), Some(cell_rect)) = (state.hovered, hovered_rect) {
        let anchor = match (scripted, response.hover_pos()) {
            (false, Some(p)) => p,
            _ => cell_rect.center(),
        } + vec2(14.0, 18.0);
        Tooltip::always_open(
            ui.ctx().clone(),
            response.layer_id,
            response.id.with("tooltip"),
            anchor,
        )
        .show(|ui| {
            ui.add(egui::Label::new(state.tooltip(h)).extend());
        });
    }

    // Frame-end hook (bench mode only).
    if let Some(slot) = end_slot {
        painter.add(egui_wgpu::Callback::new_paint_callback(
            Rect::from_min_size(rect.min, vec2(1.0, 1.0)),
            FrameEndHook(Arc::clone(slot)),
        ));
    }
    out
}
