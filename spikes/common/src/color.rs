//! Cell colouring: category hue, depth shading, hover and selection highlight.

use crate::layout::Cell;
use crate::tree::{Category, Tree};

/// Base RGB colour per category.
fn base_rgb(c: Category) -> [f32; 3] {
    match c {
        Category::Archive => [196.0, 120.0, 60.0],
        Category::Image => [80.0, 170.0, 100.0],
        Category::Video => [170.0, 80.0, 160.0],
        Category::Audio => [60.0, 160.0, 190.0],
        Category::Document => [200.0, 180.0, 70.0],
        Category::Source => [70.0, 120.0, 200.0],
        Category::Executable => [210.0, 80.0, 80.0],
        Category::Library => [130.0, 110.0, 190.0],
        Category::Cache => [140.0, 150.0, 90.0],
        Category::Other => [130.0, 130.0, 140.0],
    }
}

/// Directory fill colour: dark blue-grey that gets slightly lighter with depth.
const DIR_BASE: [f32; 3] = [44.0, 52.0, 66.0];
const SELECT_RGB: [f32; 3] = [255.0, 214.0, 64.0];

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// RGBA colour of a treemap cell.
///
/// Files use their category colour, darkened with depth; directories are dark
/// (their header strip is the visible part). Hovered cells are lightened and
/// selected cells are tinted strongly yellow.
pub fn cell_color(tree: &Tree, cell: &Cell, hovered: bool, selected: bool) -> [u8; 4] {
    let d = f32::from(cell.depth.min(10));
    let mut rgb = if cell.is_dir {
        mix(DIR_BASE, [90.0, 100.0, 120.0], d / 10.0)
    } else {
        let category = cell.node.map_or(Category::Other, |n| tree.category(n));
        let shade = 1.0 - 0.045 * d;
        let b = base_rgb(category);
        [b[0] * shade, b[1] * shade, b[2] * shade]
    };
    if cell.node.is_none() {
        // Merged "other" cells are muted so they do not read as a real file.
        rgb = mix(rgb, [100.0, 100.0, 100.0], 0.6);
    }
    if selected {
        rgb = mix(rgb, SELECT_RGB, 0.8);
    }
    if hovered {
        rgb = mix(rgb, [255.0, 255.0, 255.0], 0.4);
    }
    [
        rgb[0].clamp(0.0, 255.0) as u8,
        rgb[1].clamp(0.0, 255.0) as u8,
        rgb[2].clamp(0.0, 255.0) as u8,
        255,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Lod, Rect, layout};
    use crate::tree::{NodeId, generate};

    #[test]
    fn highlight_changes_color() {
        let t = generate(3_000, 1);
        let l = layout(
            &t,
            NodeId::ROOT,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            &Lod::default(),
        );
        let file = l
            .cells
            .iter()
            .find(|c| !c.is_dir && c.node.is_some())
            .unwrap();
        let dir = l.cells.iter().find(|c| c.is_dir).unwrap();
        let plain = cell_color(&t, file, false, false);
        assert_ne!(plain, cell_color(&t, file, true, false));
        assert_ne!(plain, cell_color(&t, file, false, true));
        assert_ne!(
            cell_color(&t, file, true, false),
            cell_color(&t, file, false, true)
        );
        assert_eq!(plain[3], 255);
        let sum = |c: [u8; 4]| u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2]);
        assert!(sum(cell_color(&t, dir, false, false)) < sum(plain));
    }
}
