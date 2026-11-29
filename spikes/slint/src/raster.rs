//! Hand-written software rasterizer for the treemap: fills cell rectangles
//! into a `SharedPixelBuffer`, which Slint then shows as an `Image`.
//! Hover and selection are overlays drawn by Slint elements, so this runs
//! only when the layout changes.

use common::{Layout, Tree, cell_color};
use slint::{Rgba8Pixel, SharedPixelBuffer};

const BACKGROUND: Rgba8Pixel = Rgba8Pixel {
    r: 14,
    g: 17,
    b: 22,
    a: 255,
};

struct Canvas<'a> {
    px: &'a mut [Rgba8Pixel],
    w: i32,
    h: i32,
}

impl Canvas<'_> {
    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
        let c = Rgba8Pixel {
            r: c[0],
            g: c[1],
            b: c[2],
            a: c[3],
        };
        let (x0, x1) = (x0.max(0), x1.min(self.w));
        let (y0, y1) = (y0.max(0), y1.min(self.h));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for y in y0..y1 {
            let row = (y * self.w) as usize;
            self.px[row + x0 as usize..row + x1 as usize].fill(c);
        }
    }
}

fn shade(c: [u8; 4], f: f32) -> [u8; 4] {
    let s = |v: u8| (f32::from(v) * f).clamp(0.0, 255.0) as u8;
    [s(c[0]), s(c[1]), s(c[2]), c[3]]
}

fn lighten(c: [u8; 4], add: u8) -> [u8; 4] {
    [
        c[0].saturating_add(add),
        c[1].saturating_add(add),
        c[2].saturating_add(add),
        c[3],
    ]
}

/// Renders `layout` (logical pixel coordinates) at `scale` into a
/// `width` x `height` buffer. Cells arrive parent-before-child, so painting in
/// order lets children overdraw their parent's body.
pub fn render(
    tree: &Tree,
    layout: &Layout,
    scale: f32,
    width: u32,
    height: u32,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let px = buf.make_mut_slice();
    px.fill(BACKGROUND);
    let mut canvas = Canvas {
        px,
        w: width as i32,
        h: height as i32,
    };
    for cell in &layout.cells {
        let r = cell.rect;
        let x0 = (r.x * scale).round() as i32;
        let y0 = (r.y * scale).round() as i32;
        let x1 = ((r.x + r.w) * scale).round() as i32;
        let y1 = ((r.y + r.h) * scale).round() as i32;
        let color = cell_color(tree, cell, false, false);
        if cell.is_dir {
            canvas.fill(x0, y0, x1, y1, color);
            if cell.header_h > 0.0 {
                let hy = y0 + (cell.header_h * scale).round() as i32;
                canvas.fill(x0, y0, x1, hy, lighten(color, 22));
            }
        } else if x1 - x0 >= 3 && y1 - y0 >= 3 {
            // Dark 1 px edge on the right and bottom separates neighbours.
            canvas.fill(x0, y0, x1, y1, shade(color, 0.55));
            canvas.fill(x0, y0, x1 - 1, y1 - 1, color);
        } else {
            canvas.fill(x0, y0, x1, y1, color);
        }
    }
    buf
}
