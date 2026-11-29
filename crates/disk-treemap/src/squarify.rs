//! Squarified strip layout (Bruls, Huizing, van Wijk, 2000), written from the paper's idea:
//! fill the remaining rectangle strip by strip along its shorter side, and keep adding items
//! to the current strip while the worst aspect ratio in it does not get worse.

/// A rectangle by its four edges, in `f64`. Internal; converted to [`crate::Rect`] once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edges {
    pub(crate) x0: f64,
    pub(crate) y0: f64,
    pub(crate) x1: f64,
    pub(crate) y1: f64,
}

impl Edges {
    pub(crate) fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    pub(crate) fn height(&self) -> f64 {
        self.y1 - self.y0
    }
}

/// Worst aspect ratio of a strip.
///
/// `sum`, `max` and `min` are the total, largest and smallest weight in the strip, `side` is
/// the length of the side the strip is laid along, and `scale` is area per unit of weight.
fn worst_ratio(sum: f64, max: f64, min: f64, side: f64, scale: f64) -> f64 {
    let side_sq = side * side;
    let area_sq = scale * sum * sum;
    (side_sq * max / area_sq).max(area_sq / (side_sq * min))
}

/// Tiles `area` with one rectangle per weight and reports them through `place`.
///
/// `weights` must be positive and finite and are laid out in the given order (callers sort
/// them descending, which is what makes the result squarified). `place(i, rect)` is called
/// exactly once per index, in increasing index order. The rectangles tile `area` exactly:
/// the last strip and the last item of each strip end on the parent's far edge, so no
/// rounding error accumulates.
pub(crate) fn squarify(weights: &[f64], area: Edges, mut place: impl FnMut(usize, Edges)) {
    let n = weights.len();
    let mut rest = area;
    let mut remaining: f64 = weights.iter().sum();
    let mut start = 0;
    while start < n {
        let (w, h) = (rest.width(), rest.height());
        // Strips run along the shorter side: tall strips (stacked vertically) when the
        // remaining rectangle is wider than tall, flat strips otherwise.
        let vertical = w >= h;
        let side = if vertical { h } else { w };
        let scale = if remaining > 0.0 {
            w * h / remaining
        } else {
            0.0
        };

        let mut end = start + 1;
        let mut sum = weights[start];
        let (mut max, mut min) = (weights[start], weights[start]);
        let mut worst = worst_ratio(sum, max, min, side, scale);
        while end < n {
            let next = weights[end];
            let (new_sum, new_max, new_min) = (sum + next, max.max(next), min.min(next));
            let candidate = worst_ratio(new_sum, new_max, new_min, side, scale);
            if candidate > worst {
                break;
            }
            (sum, max, min, worst) = (new_sum, new_max, new_min, candidate);
            end += 1;
        }

        let last = end == n;
        let share = if last || remaining <= 0.0 {
            1.0
        } else {
            (sum / remaining).min(1.0)
        };
        // Thickness of the strip across the shorter side's perpendicular.
        let (strip_start, strip_end) = if vertical {
            (
                rest.x0,
                if last {
                    rest.x1
                } else {
                    w.mul_add(share, rest.x0)
                },
            )
        } else {
            (
                rest.y0,
                if last {
                    rest.y1
                } else {
                    h.mul_add(share, rest.y0)
                },
            )
        };

        let (along_start, along_len, along_end) = if vertical {
            (rest.y0, h, rest.y1)
        } else {
            (rest.x0, w, rest.x1)
        };
        let mut cumulative = 0.0;
        let mut from = along_start;
        for (i, &weight) in weights.iter().enumerate().take(end).skip(start) {
            cumulative += weight;
            let to = if i + 1 == end {
                along_end
            } else {
                along_len
                    .mul_add(cumulative / sum, along_start)
                    .min(along_end)
            };
            let edges = if vertical {
                Edges {
                    x0: strip_start,
                    y0: from,
                    x1: strip_end,
                    y1: to,
                }
            } else {
                Edges {
                    x0: from,
                    y0: strip_start,
                    x1: to,
                    y1: strip_end,
                }
            };
            place(i, edges);
            from = to;
        }

        if vertical {
            rest.x0 = strip_end;
        } else {
            rest.y0 = strip_end;
        }
        remaining -= sum;
        start = end;
    }
}
