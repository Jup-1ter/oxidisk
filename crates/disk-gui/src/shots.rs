//! Headless frame renderer for layout checks (test only).
//!
//! The window is driven through [`egui::Context::run_ui`] with a synthetic
//! viewport, so a layout can be rendered at any size without a display or a
//! GPU. The painted meshes go through a small software rasteriser that writes
//! binary PPM files when `OXIDISK_SHOTS=<dir>` is set; without it the same
//! frames only feed the layout assertions of the tests.

#![expect(
    clippy::redundant_pub_crate,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::suboptimal_flops,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::explicit_iter_loop,
    reason = "a test-only software rasteriser: pixel arithmetic and long scenario scripts"
)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use disk_app::{Command, Platform, ScanBackend};
use disk_core::ports::{Capabilities, EntryError, EntryErrorKind, FileId};
use disk_core::snapshot::{
    NodeFlags, NodeId, NodeKind, NodeSpec, SideTable, Snapshot, SnapshotBuilder,
};
use disk_scan::{CancelToken, MountPolicy, ScanConfig, ScanEvent, ScanOutcome};
use eframe::egui::{self, Color32, epaint};

use crate::Gui;

/// Reference time of the fixture (scan start).
const REFERENCE: u64 = 1_780_000_000;
const DAY: u64 = 86_400;

/// One entry of the fixture description.
enum Entry {
    Dir(String, Vec<Self>),
    File(String, u64, u64),
    /// An unreadable directory (permission denied).
    Locked(String),
}

fn dir(name: &str, children: Vec<Entry>) -> Entry {
    Entry::Dir(name.to_owned(), children)
}

fn file(name: &str, bytes: u64, age_days: u64) -> Entry {
    Entry::File(name.to_owned(), bytes, age_days)
}

/// Deterministic pseudo-random sequence.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }
}

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

fn many(
    rng: &mut Lcg,
    count: usize,
    stem: &str,
    ext: &str,
    low: u64,
    high: u64,
    age: (u64, u64),
) -> Vec<Entry> {
    (0..count)
        .map(|index| {
            file(
                &format!("{stem}{index:03}.{ext}"),
                rng.range(low, high),
                rng.range(age.0, age.1),
            )
        })
        .collect()
}

/// A home directory with the usual space hogs.
fn home(with_errors: bool) -> Entry {
    let mut rng = Lcg(7);
    let mut cache = vec![
        dir(
            "mesa_shader_cache",
            many(&mut rng, 40, "s", "bin", 8_000, 900_000, (1, 90)),
        ),
        dir(
            "mozilla",
            many(&mut rng, 60, "cache2-", "bin", 4_000, 3 * MIB, (0, 30)),
        ),
        dir(
            "pip",
            many(&mut rng, 25, "wheel-", "whl", 100_000, 40 * MIB, (30, 400)),
        ),
    ];
    if with_errors {
        cache.push(Entry::Locked("systemd-private".to_owned()));
    }
    let mut local_share = vec![
        dir(
            "Steam",
            vec![dir(
                "steamapps",
                vec![
                    file("game-one.pak", 38 * GIB, 120),
                    file("game-two.pak", 21 * GIB, 300),
                    file("shadercache.db", 2 * GIB, 8),
                ],
            )],
        ),
        dir(
            "Trash",
            many(&mut rng, 30, "deleted-", "bin", 10_000, 80 * MIB, (2, 200)),
        ),
    ];
    local_share.push(dir(
        "nvim",
        many(&mut rng, 20, "swap", "tmp", 4_000, 400_000, (0, 40)),
    ));
    dir(
        "u",
        vec![
            dir(
                "Videos",
                vec![
                    file("holiday-2023.mkv", 7 * GIB, 900),
                    file("conference-talk.mp4", 3 * GIB, 410),
                    file("screencast-0412.webm", 900 * MIB, 40),
                    file("lecture-series.mkv", 5 * GIB, 700),
                ],
            ),
            dir(
                "Downloads",
                vec![
                    file("nixos-minimal.iso", 1_100 * MIB, 25),
                    file("archive-backup.tar.zst", 4 * GIB, 61),
                    file("manual.pdf", 12 * MIB, 5),
                    file("setup.AppImage", 220 * MIB, 14),
                    file("дневник-2024.pdf", 3 * MIB, 77),
                ],
            ),
            dir(
                "Pictures",
                many(&mut rng, 140, "IMG_", "jpg", 2 * MIB, 9 * MIB, (3, 1_800)),
            ),
            dir("Documents", {
                let mut documents =
                    many(&mut rng, 30, "report-", "pdf", 100_000, 6 * MIB, (1, 900));
                documents.extend(many(
                    &mut rng,
                    25,
                    "notes-",
                    "odt",
                    20_000,
                    400_000,
                    (1, 900),
                ));
                documents
            }),
            dir(
                "projects",
                vec![
                    dir(
                        "oxidisk",
                        vec![
                            dir(
                                "target",
                                many(&mut rng, 150, "deps-", "rlib", 20_000, 90 * MIB, (0, 6)),
                            ),
                            dir(
                                "src",
                                many(&mut rng, 24, "mod", "rs", 2_000, 90_000, (0, 20)),
                            ),
                            file("Cargo.lock", 103_000, 1),
                        ],
                    ),
                    dir(
                        "webapp",
                        vec![
                            dir(
                                "node_modules",
                                many(&mut rng, 220, "pkg", "js", 800, 2 * MIB, (20, 300)),
                            ),
                            dir(
                                "src",
                                many(&mut rng, 30, "view", "ts", 1_000, 40_000, (0, 40)),
                            ),
                        ],
                    ),
                ],
            ),
            dir(".cache", cache),
            dir(".local", vec![dir("share", local_share)]),
            dir(
                ".config",
                many(&mut rng, 40, "app", "toml", 200, 60_000, (0, 700)),
            ),
        ],
    )
}

/// Preorder-flattened aggregate of one entry.
struct Flat {
    name: String,
    kind: NodeKind,
    locked: bool,
    alloc: u64,
    apparent: u64,
    files: u32,
    dirs: u32,
    inodes: u32,
    mtime: u64,
    children: Vec<Self>,
}

fn flatten(entry: Entry) -> Flat {
    match entry {
        Entry::File(name, bytes, age) => Flat {
            name,
            kind: NodeKind::File,
            locked: false,
            alloc: bytes.div_ceil(4096) * 4096,
            apparent: bytes,
            files: 1,
            dirs: 0,
            inodes: 1,
            mtime: REFERENCE - age * DAY,
            children: Vec::new(),
        },
        Entry::Locked(name) => Flat {
            name,
            kind: NodeKind::Dir,
            locked: true,
            alloc: 0,
            apparent: 0,
            files: 0,
            dirs: 1,
            inodes: 0,
            mtime: REFERENCE - 3 * DAY,
            children: Vec::new(),
        },
        Entry::Dir(name, children) => {
            let mut children: Vec<Flat> = children.into_iter().map(flatten).collect();
            children.sort_by(|a, b| b.alloc.cmp(&a.alloc).then_with(|| a.name.cmp(&b.name)));
            let sum = |f: fn(&Flat) -> u64| children.iter().map(f).sum::<u64>();
            let dir_alloc = 4096;
            Flat {
                name,
                kind: NodeKind::Dir,
                locked: false,
                alloc: sum(|c| c.alloc) + dir_alloc,
                apparent: sum(|c| c.apparent) + dir_alloc,
                files: u32::try_from(sum(|c| u64::from(c.files))).unwrap_or(u32::MAX),
                dirs: u32::try_from(sum(|c| u64::from(c.dirs))).unwrap_or(u32::MAX) + 1,
                inodes: u32::try_from(sum(|c| u64::from(c.inodes))).unwrap_or(u32::MAX),
                mtime: REFERENCE - DAY,
                children,
            }
        }
    }
}

fn count(flat: &Flat) -> u32 {
    1 + flat.children.iter().map(count).sum::<u32>()
}

fn emit(
    builder: &mut SnapshotBuilder,
    flat: &Flat,
    parent: Option<NodeId>,
    dirs: &mut Vec<NodeId>,
    errors: &mut Vec<(NodeId, EntryError)>,
) -> NodeId {
    let incomplete = subtree_locked(flat);
    let spec = NodeSpec {
        parent,
        subtree_len: count(flat),
        kind: flat.kind,
        flags: if incomplete {
            NodeFlags::INCOMPLETE
        } else {
            NodeFlags::EMPTY
        },
        error: flat
            .locked
            .then_some(EntryErrorKind::PermissionDenied(None)),
        mtime: Some(UNIX_EPOCH + Duration::from_secs(flat.mtime)),
        alloc_total: flat.alloc,
        apparent_total: flat.apparent,
        files: flat.files,
        dirs: flat.dirs,
        inodes: flat.inodes,
    };
    let id = builder
        .push_node(OsStr::new(&flat.name), spec)
        .expect("fixture node");
    if flat.kind == NodeKind::Dir {
        dirs.push(id);
    }
    if flat.locked {
        errors.push((
            id,
            EntryError {
                kind: EntryErrorKind::PermissionDenied(None),
                os_code: Some(13),
            },
        ));
    }
    for child in &flat.children {
        emit(builder, child, Some(id), dirs, errors);
    }
    id
}

fn subtree_locked(flat: &Flat) -> bool {
    flat.locked || flat.children.iter().any(subtree_locked)
}

/// The fixture snapshot rooted at `/home/u`.
pub(crate) fn fixture(with_errors: bool) -> Snapshot {
    let flat = flatten(home(with_errors));
    let mut builder = SnapshotBuilder::new(
        PathBuf::from("/home/u"),
        UNIX_EPOCH + Duration::from_secs(REFERENCE),
        Capabilities::default(),
    );
    builder.reserve(2048, 24_000);
    let mut dirs = Vec::new();
    let mut errors = Vec::new();
    emit(&mut builder, &flat, None, &mut dirs, &mut errors);
    builder.set_file_ids(SideTable::from_rows(
        dirs.iter()
            .map(|id| (*id, FileId::new(1, id.index() as u64 + 1)))
            .collect(),
    ));
    builder.set_errors(SideTable::from_rows(errors));
    builder.set_elapsed(Duration::from_millis(1840));
    builder.build().expect("valid fixture")
}

/// Scan backend that returns the fixture at once.
struct FixtureBackend {
    with_errors: bool,
}

impl ScanBackend for FixtureBackend {
    fn scan(
        &self,
        _config: &ScanConfig,
        _cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        on_event(ScanEvent::Started);
        ScanOutcome::Completed(fixture(self.with_errors))
    }
}

/// A software-rendered window around a [`Gui`].
pub(crate) struct Shot {
    pub(crate) ctx: egui::Context,
    pub(crate) gui: Gui,
    frame: eframe::Frame,
    atlas: Vec<Color32>,
    atlas_size: [usize; 2],
    time: f64,
    last_shapes: Vec<epaint::ClippedShape>,
    last_size: egui::Vec2,
    pub(crate) ppp: f32,
}

/// An RGBA picture.
pub(crate) struct Image {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) pixels: Vec<[u8; 4]>,
}

impl Image {
    /// Writes a binary PPM.
    pub(crate) fn write_ppm(&self, path: &Path) {
        let mut data = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        for pixel in &self.pixels {
            data.extend_from_slice(&pixel[..3]);
        }
        std::fs::write(path, data).expect("write ppm");
    }
}

impl Shot {
    /// A window on the fixture platform.
    pub(crate) fn new(with_errors: bool) -> Self {
        let ctx = egui::Context::default();
        let platform =
            Platform::new(Box::new(FixtureBackend { with_errors })).with_cleanup_enabled(true);
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let gui = Gui::new(&creation, platform, None);
        Self {
            ctx,
            gui,
            frame: eframe::Frame::_new_kittest(),
            atlas: Vec::new(),
            atlas_size: [0, 0],
            time: 0.0,
            last_shapes: Vec::new(),
            last_size: egui::vec2(0.0, 0.0),
            ppp: 1.0,
        }
    }

    /// Chooses the fixture root, scans and waits for the snapshot.
    pub(crate) fn scan(&mut self, size: (f32, f32)) {
        self.gui
            .app
            .handle(Command::ChooseRoot(PathBuf::from("/home/u")));
        self.gui.app.handle(Command::StartScan);
        let start = Instant::now();
        while self.gui.app.state().snapshot.is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "scan timed out");
            std::thread::sleep(Duration::from_millis(5));
            self.frames(size, 1, Vec::new());
        }
        self.frames(size, 3, Vec::new());
    }

    /// Runs `count` frames at `size` with `events` in the first one.
    pub(crate) fn frames(&mut self, size: (f32, f32), count: usize, events: Vec<egui::Event>) {
        self.ctx.set_pixels_per_point(self.ppp);
        let mut events = Some(events);
        for _ in 0..count {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size.0, size.1),
                )),
                time: Some(self.time),
                events: events.take().unwrap_or_default(),
                ..egui::RawInput::default()
            };
            let Self {
                ctx, gui, frame, ..
            } = self;
            let mut output = ctx.run_ui(input, |ui| eframe::App::ui(gui, ui, frame));
            for (id, deltas) in &output.textures_delta.set {
                if *id == egui::TextureId::Managed(0) {
                    for delta in deltas.iter() {
                        self.apply_texture(delta);
                    }
                }
            }
            output.textures_delta.clear();
            self.last_shapes = output.shapes;
        }
        self.last_size = egui::vec2(size.0, size.1);
    }

    fn apply_texture(&mut self, delta: &epaint::ImageDelta) {
        let epaint::ImageData::Color(image) = &delta.image;
        match delta.pos {
            None => {
                self.atlas_size = image.size;
                self.atlas = image.pixels.clone();
            }
            Some([x0, y0]) => {
                for row in 0..image.size[1] {
                    for column in 0..image.size[0] {
                        let target = (y0 + row) * self.atlas_size[0] + x0 + column;
                        if let Some(slot) = self.atlas.get_mut(target) {
                            *slot = image.pixels[row * image.size[0] + column];
                        }
                    }
                }
            }
        }
    }

    /// Clicks at `pos` (points) and runs a few frames.
    pub(crate) fn click(&mut self, size: (f32, f32), pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frames(size, 1, vec![egui::Event::PointerMoved(pos)]);
        self.frames(size, 1, vec![button(true)]);
        self.frames(size, 1, vec![button(false)]);
        self.frames(size, 3, Vec::new());
    }

    /// Centre of the first painted text equal to `label`.
    pub(crate) fn find_text(&self, label: &str) -> Option<egui::Pos2> {
        fn walk(shape: &epaint::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                epaint::Shape::Text(text) => {
                    (text.galley.text() == label).then(|| text.pos + text.galley.size() * 0.5)
                }
                epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, label)),
                _ => None,
            }
        }
        self.last_shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, label))
    }

    /// Every painted text with its rectangle, for overlap checks.
    pub(crate) fn texts(&self) -> Vec<(String, egui::Rect, egui::Rect)> {
        fn walk(
            shape: &epaint::Shape,
            clip: egui::Rect,
            out: &mut Vec<(String, egui::Rect, egui::Rect)>,
        ) {
            match shape {
                epaint::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                    clip,
                )),
                epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, clip, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &self.last_shapes {
            walk(&clipped.shape, clipped.clip_rect, &mut out);
        }
        out
    }

    /// Rasterises the last frame.
    pub(crate) fn image(&self) -> Image {
        let ppp = self.ppp;
        let width = (self.last_size.x * ppp).round() as usize;
        let height = (self.last_size.y * ppp).round() as usize;
        let mut buffer = vec![[0.0_f32, 0.0, 0.0, 0.0]; width * height];
        let primitives = self.ctx.tessellate(self.last_shapes.clone(), ppp);
        for primitive in &primitives {
            let epaint::Primitive::Mesh(mesh) = &primitive.primitive else {
                continue;
            };
            if mesh.texture_id != egui::TextureId::Managed(0) {
                continue;
            }
            let clip = primitive.clip_rect;
            let (cx0, cy0, cx1, cy1) = (
                (clip.min.x * ppp).floor().max(0.0) as usize,
                (clip.min.y * ppp).floor().max(0.0) as usize,
                ((clip.max.x * ppp).ceil().max(0.0) as usize).min(width),
                ((clip.max.y * ppp).ceil().max(0.0) as usize).min(height),
            );
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let v = [
                    mesh.vertices[triangle[0] as usize],
                    mesh.vertices[triangle[1] as usize],
                    mesh.vertices[triangle[2] as usize],
                ];
                self.fill_triangle(&mut buffer, width, (cx0, cy0, cx1, cy1), &v, ppp);
            }
        }
        let pixels = buffer
            .iter()
            .map(|p| {
                // Composite over black, which only matters outside any panel.
                let to_u8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                [to_u8(p[0]), to_u8(p[1]), to_u8(p[2]), 255]
            })
            .collect();
        Image {
            width,
            height,
            pixels,
        }
    }

    fn sample(&self, uv: egui::Pos2) -> [f32; 4] {
        let [w, h] = self.atlas_size;
        if w == 0 || h == 0 {
            return [1.0; 4];
        }
        let x = ((uv.x * w as f32) as usize).min(w - 1);
        let y = ((uv.y * h as f32) as usize).min(h - 1);
        let c = self.atlas[y * w + x];
        [
            f32::from(c.r()) / 255.0,
            f32::from(c.g()) / 255.0,
            f32::from(c.b()) / 255.0,
            f32::from(c.a()) / 255.0,
        ]
    }

    fn fill_triangle(
        &self,
        buffer: &mut [[f32; 4]],
        width: usize,
        clip: (usize, usize, usize, usize),
        v: &[epaint::Vertex; 3],
        ppp: f32,
    ) {
        let p = [
            (v[0].pos.x * ppp, v[0].pos.y * ppp),
            (v[1].pos.x * ppp, v[1].pos.y * ppp),
            (v[2].pos.x * ppp, v[2].pos.y * ppp),
        ];
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
        if area.abs() < 1.0e-6 {
            return;
        }
        let min_x = p
            .iter()
            .map(|q| q.0)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(clip.0 as f32) as usize;
        let max_x = (p
            .iter()
            .map(|q| q.0)
            .fold(f32::MIN, f32::max)
            .ceil()
            .max(0.0) as usize)
            .min(clip.2);
        let min_y = p
            .iter()
            .map(|q| q.1)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(clip.1 as f32) as usize;
        let max_y = (p
            .iter()
            .map(|q| q.1)
            .fold(f32::MIN, f32::max)
            .ceil()
            .max(0.0) as usize)
            .min(clip.3);
        for y in min_y..max_y {
            for x in min_x..max_x {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = ((p[1].0 - px) * (p[2].1 - py) - (p[1].1 - py) * (p[2].0 - px)) / area;
                let w1 = ((p[2].0 - px) * (p[0].1 - py) - (p[2].1 - py) * (p[0].0 - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1.0e-4 || w1 < -1.0e-4 || w2 < -1.0e-4 {
                    continue;
                }
                let uv = egui::pos2(
                    w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x,
                    w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y,
                );
                let tex = self.sample(uv);
                let channel = |i: usize| {
                    let c = |k: usize| {
                        f32::from(
                            [
                                v[k].color.r(),
                                v[k].color.g(),
                                v[k].color.b(),
                                v[k].color.a(),
                            ][i],
                        ) / 255.0
                    };
                    w0 * c(0) + w1 * c(1) + w2 * c(2)
                };
                let src = [
                    channel(0) * tex[0],
                    channel(1) * tex[1],
                    channel(2) * tex[2],
                    channel(3) * tex[3],
                ];
                let dst = &mut buffer[y * width + x];
                let inverse = 1.0 - src[3];
                for i in 0..4 {
                    dst[i] = src[i] + dst[i] * inverse;
                }
            }
        }
    }
}

/// Window sizes of the screenshot matrix, as (name, width, height, scale).
pub(crate) const SIZES: [(&str, f32, f32, f32); 6] = [
    ("w800x500", 800.0, 500.0, 1.0),
    ("w1024x640", 1024.0, 640.0, 1.0),
    ("w1280x800", 1280.0, 800.0, 1.0),
    ("w1920x1080", 1920.0, 1080.0, 1.0),
    ("w640x960-tall", 640.0, 960.0, 1.0),
    ("w1900x420-wide", 1900.0, 420.0, 1.0),
];

/// Output directory for pictures, if requested.
pub(crate) fn shots_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("OXIDISK_SHOTS")?);
    std::fs::create_dir_all(&dir).expect("create the shots directory");
    Some(dir)
}

/// Render the whole matrix with `tag` as a file-name prefix.
pub(crate) fn matrix(tag: &str, prepare: impl Fn(&mut Shot, (f32, f32))) {
    let Some(dir) = shots_dir() else {
        return;
    };
    for (name, width, height, ppp) in SIZES {
        let mut shot = Shot::new(true);
        shot.ppp = ppp;
        let size = (width, height);
        shot.frames(size, 3, Vec::new());
        shot.scan(size);
        prepare(&mut shot, size);
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(30));
            shot.frames(size, 2, Vec::new());
        }
        shot.image()
            .write_ppm(&dir.join(format!("{tag}-{name}.ppm")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: UX-001
    #[test]
    fn fixture_is_a_valid_snapshot_with_errors() {
        let snapshot = fixture(true);
        assert!(snapshot.nodes().count() > 800);
        assert_eq!(snapshot.summary().errors, 1);
        assert!(snapshot.summary().incomplete);
        assert!(!fixture(false).summary().incomplete);
    }

    #[test]
    fn baseline_matrix() {
        matrix("new", |_, _| {});
        matrix("new-sel", |shot, size| {
            shot.gui.app.handle(Command::SelectId(
                shot.gui.app.state().view_root.expect("root"),
                disk_app::SelectMode::Replace,
            ));
            shot.frames(size, 3, Vec::new());
        });
    }

    /// Window sizes the shell must hold together at, down to its minimum.
    const LAYOUT_SIZES: [(f32, f32); 7] = [
        (480.0, 360.0),
        (560.0, 900.0),
        (800.0, 500.0),
        (1024.0, 640.0),
        (1280.0, 800.0),
        (1900.0, 420.0),
        (2560.0, 1440.0),
    ];

    // covers: UX-001
    #[test]
    fn nothing_is_painted_outside_the_window() {
        for (width, height) in LAYOUT_SIZES {
            let size = (width, height);
            let mut shot = Shot::new(true);
            shot.frames(size, 3, Vec::new());
            shot.scan(size);
            for _ in 0..4 {
                std::thread::sleep(Duration::from_millis(30));
                shot.frames(size, 2, Vec::new());
            }
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            let texts = shot.texts();
            assert!(!texts.is_empty(), "{width}x{height}: nothing painted");
            for (text, rect, clip) in texts {
                assert!(
                    window.expand(0.5).contains_rect(clip),
                    "{width}x{height}: the clip of {text:?} leaves the window: {clip:?}"
                );
                let visible = clip.intersect(rect);
                assert!(
                    visible.width() <= 0.0
                        || visible.height() <= 0.0
                        || window.expand(0.5).contains_rect(visible),
                    "{width}x{height}: {text:?} sticks out: {visible:?}"
                );
            }
            for label in ["Scan", "Menu", "Filters"] {
                assert!(
                    shot.find_text(label).is_some(),
                    "{width}x{height}: the {label:?} control is not reachable"
                );
            }
        }
    }

    // covers: UX-001
    #[test]
    fn floating_windows_stay_on_screen_and_keep_their_size() {
        for (width, height) in [(480.0, 360.0), (800.0, 500.0), (1280.0, 708.0)] {
            let size = (width, height);
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            for which in 0..4 {
                let mut shot = Shot::new(true);
                shot.frames(size, 3, Vec::new());
                shot.scan(size);
                match which {
                    0 => shot.gui.show_statistics = true,
                    1 => shot.gui.show_largest = true,
                    2 => shot.gui.show_catalog = true,
                    _ => shot.gui.show_report = true,
                }
                for _ in 0..4 {
                    std::thread::sleep(Duration::from_millis(20));
                    shot.frames(size, 2, Vec::new());
                }
                for (text, rect, clip) in shot.texts() {
                    assert!(
                        window.expand(0.5).contains_rect(clip),
                        "{width}x{height} window {which}: clip of {text:?} leaves the screen: {clip:?}"
                    );
                    let _ = rect;
                }
                if let Some(dir) = shots_dir() {
                    shot.image()
                        .write_ppm(&dir.join(format!("window{which}-{width}x{height}.ppm")));
                }
            }
        }
    }

    /// Colour of the pixel at `pos` (points) of the last frame.
    fn pixel(shot: &Shot, pos: egui::Pos2) -> [u8; 3] {
        let image = shot.image();
        let (x, y) = (pos.x.round() as usize, pos.y.round() as usize);
        let [r, g, b, _] = image.pixels[y * image.width + x];
        [r, g, b]
    }

    // covers: MAP-002, CLEAN-010, PERF-003
    #[test]
    fn a_selected_cell_shows_and_keeps_its_mark_tint() {
        let size = (1280.0, 800.0);
        let mut shot = Shot::new(false);
        shot.frames(size, 3, Vec::new());
        shot.scan(size);
        let bounds = shot.gui.last_map_bounds.expect("map bounds");
        let origin = shot.gui.last_map_rect.expect("map rect").min;
        let layout = shot.gui.app.map_layout(bounds).expect("layout");
        // The largest leaf: big enough that its centre is clear of the
        // selection stroke along the edge.
        let (id, centre) = layout
            .cells()
            .iter()
            .filter(|cell| cell.kind == disk_treemap::CellKind::Leaf)
            .filter(|cell| cell.rect.width() > 14.0 && cell.rect.height() > 14.0)
            .max_by(|a, b| {
                (a.rect.width() * a.rect.height()).total_cmp(&(b.rect.width() * b.rect.height()))
            })
            .and_then(|cell| {
                let rect = cell.rect;
                Some((
                    cell.node?,
                    origin
                        + egui::vec2(
                            f32::midpoint(rect.min.x, rect.max.x),
                            f32::midpoint(rect.min.y, rect.max.y),
                        ),
                ))
            })
            .expect("a leaf cell");
        let path = shot
            .gui
            .app
            .state()
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.node_path(id))
            .expect("node path");
        let select = |shot: &mut Shot, mode| {
            shot.gui.app.handle(Command::SelectId(id, mode));
            shot.frames(size, 3, Vec::new());
        };
        let mark = |shot: &mut Shot, on: bool| {
            shot.gui.app.handle(if on {
                Command::Mark(path.clone())
            } else {
                Command::Unmark(path.clone())
            });
            shot.frames(size, 3, Vec::new());
        };

        let plain = pixel(&shot, centre);
        mark(&mut shot, true);
        let marked = pixel(&shot, centre);
        assert_ne!(marked, plain, "an unselected cell takes the mark tint");
        mark(&mut shot, false);
        assert_eq!(pixel(&shot, centre), plain, "unmarking restores the fill");

        select(&mut shot, disk_app::SelectMode::Replace);
        let selected = pixel(&shot, centre);
        assert_ne!(selected, plain, "selection is visible");
        mark(&mut shot, true);
        assert_ne!(
            pixel(&shot, centre),
            selected,
            "marking a selected cell must change its colour"
        );
        mark(&mut shot, false);
        assert_eq!(
            pixel(&shot, centre),
            selected,
            "unmarking a selected cell must restore it"
        );

        // Marked while selected, then deselected: the cached mesh must not
        // remember the selection it was rebuilt under.
        mark(&mut shot, true);
        select(&mut shot, disk_app::SelectMode::Toggle);
        assert_eq!(
            pixel(&shot, centre),
            marked,
            "a cell marked while selected keeps its tint once deselected"
        );
    }

    // covers: CLEAN-010, CLEAN-013
    #[test]
    fn space_marks_and_unmarks_every_selected_item() {
        let size = (1280.0, 800.0);
        let mut shot = Shot::new(false);
        shot.frames(size, 3, Vec::new());
        shot.scan(size);
        let bounds = shot.gui.last_map_bounds.expect("map bounds");
        let layout = shot.gui.app.map_layout(bounds).expect("layout");
        let ids: Vec<_> = layout
            .cells()
            .iter()
            .filter(|cell| cell.kind == disk_treemap::CellKind::Leaf)
            .filter_map(|cell| cell.node)
            .take(3)
            .collect();
        assert_eq!(ids.len(), 3, "the fixture has at least three leaves");
        for (index, id) in ids.iter().enumerate() {
            let mode = if index == 0 {
                disk_app::SelectMode::Replace
            } else {
                disk_app::SelectMode::Toggle
            };
            shot.gui.app.handle(Command::SelectId(*id, mode));
        }
        shot.frames(size, 3, Vec::new());
        let space = |pressed| egui::Event::Key {
            key: egui::Key::Space,
            physical_key: Some(egui::Key::Space),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let marked = |shot: &Shot| {
            ids.iter()
                .filter(|id| shot.gui.app.is_node_marked(**id))
                .count()
        };

        shot.frames(size, 2, vec![space(true), space(false)]);
        assert_eq!(marked(&shot), 3, "Space marks all selected items");
        shot.frames(size, 2, vec![space(true), space(false)]);
        assert_eq!(marked(&shot), 0, "Space again unmarks all of them");
    }

    // covers: CAT-001, UX-001
    #[test]
    fn catalog_action_buttons_are_never_elided() {
        let labels = [
            disk_app::text::en(disk_app::text::Msg::Mark),
            disk_app::text::en(disk_app::text::Msg::Unmark),
        ];
        for size in [(480.0, 360.0), (800.0, 500.0), (1280.0, 800.0)] {
            let mut shot = Shot::new(false);
            shot.frames(size, 3, Vec::new());
            shot.scan(size);
            shot.gui.show_catalog = true;
            for _ in 0..4 {
                std::thread::sleep(Duration::from_millis(20));
                shot.frames(size, 2, Vec::new());
            }
            // A galley keeps its whole text when it is elided, so compare the
            // painted width with the width the full label needs.
            let texts = shot.texts();
            let buttons: Vec<_> = texts
                .iter()
                .filter(|(text, _, clip)| labels.contains(&text.as_str()) && clip.width() < 400.0)
                .collect();
            // A window narrower than the table scrolls sideways, and cells
            // scrolled out of view are not painted at all.
            assert!(
                size.0 < 600.0 || !buttons.is_empty(),
                "{size:?}: no action button is painted"
            );
            for (text, rect, _) in buttons {
                let full = crate::text_width(&shot.ctx, text);
                assert!(
                    rect.width() + 1.0 >= full,
                    "{size:?}: {text:?} is painted {} wide but needs {full}",
                    rect.width()
                );
            }
        }
    }

    /// Rectangle of the only floating window of `shot`.
    fn floating_window(shot: &Shot) -> egui::Rect {
        let layers: Vec<egui::LayerId> = shot.ctx.memory(|memory| {
            memory
                .areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|layer| layer.order == egui::Order::Middle)
                .collect()
        });
        assert_eq!(layers.len(), 1, "exactly one floating window: {layers:?}");
        shot.ctx
            .memory(|memory| memory.area_rect(layers[0].id))
            .expect("window rectangle")
    }

    // covers: CAT-001, UX-001
    #[test]
    fn catalog_window_fits_its_content_and_fills_its_width() {
        for size in [(1280.0, 800.0), (2560.0, 1440.0)] {
            let mut shot = Shot::new(false);
            shot.frames(size, 3, Vec::new());
            shot.scan(size);
            shot.gui.show_catalog = true;
            for _ in 0..4 {
                std::thread::sleep(Duration::from_millis(20));
                shot.frames(size, 2, Vec::new());
            }
            let rows = shot.gui.catalog_cache.as_ref().expect("catalog").rows.len();
            assert!(rows > 0, "the fixture has catalog matches");
            let window = floating_window(&shot);
            // A handful of rows never needs the 420 points the window asks for.
            assert!(
                window.height() < 380.0,
                "{size:?}: {rows} rows in a window {} tall",
                window.height()
            );
            // Every row is painted: nothing hides behind a scroll bar.
            let buttons = shot
                .texts()
                .iter()
                .filter(|(text, rect, _)| {
                    matches!(text.as_str(), "Mark for deletion" | "Unmark")
                        && window.contains_rect(*rect)
                })
                .count();
            assert_eq!(buttons, rows, "{size:?}: every row is visible");
            // The table reaches the right edge of the window.
            let action = shot
                .texts()
                .iter()
                .find(|(text, ..)| text == "Action")
                .map(|(_, rect, _)| *rect)
                .expect("the action header");
            let last_column_right = window.right() - action.right();
            assert!(
                last_column_right < 120.0,
                "{size:?}: the table stops {last_column_right} short of the window edge"
            );
        }
    }

    // covers: SCAN-014
    #[test]
    fn choosing_in_the_options_popover_keeps_it_open() {
        let size = (1024.0, 640.0);
        let mut shot = Shot::new(true);
        shot.scan(size);
        let at = shot.find_text("Options").expect("options button");
        shot.click(size, at);
        assert!(
            shot.find_text("Scan options").is_some(),
            "popover did not open"
        );
        let wanted = MountPolicy::StayOnFilesystem;
        assert_ne!(shot.gui.app.state().mount_policy, wanted);
        let at = shot
            .find_text(disk_app::text::mount_policy(wanted))
            .expect("the policy is listed");
        shot.click(size, at);
        assert_eq!(shot.gui.app.state().mount_policy, wanted);
        assert!(
            shot.find_text("Scan options").is_some(),
            "a click on an option closed the popover"
        );
    }

    #[test]
    fn start_view_lists_every_place() {
        let Some(dir) = shots_dir() else {
            return;
        };
        for size in [(1280.0, 708.0), (640.0, 720.0)] {
            let mut shot = Shot::new(false);
            shot.gui.places = Some(
                (0..20)
                    .map(|index| disk_app::Place {
                        label: format!("/mnt/disk{index}"),
                        path: PathBuf::from(format!("/mnt/disk{index}")),
                        kind: disk_app::PlaceKind::Filesystem {
                            fs_type: "btrfs".into(),
                            network: index % 7 == 0,
                        },
                    })
                    .collect(),
            );
            shot.frames(size, 6, Vec::new());
            shot.image()
                .write_ppm(&dir.join(format!("start-many-{}x{}.ppm", size.0, size.1)));
        }
    }

    #[test]
    fn resize_states() {
        let Some(dir) = shots_dir() else {
            return;
        };
        let mut shot = Shot::new(true);
        let first = (640.0, 720.0);
        shot.frames(first, 3, Vec::new());
        shot.scan(first);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(30));
            shot.frames(first, 2, Vec::new());
        }
        shot.image().write_ppm(&dir.join("resize-640x720.ppm"));
        // Shrink the window and draw before the treemap layout can follow.
        let smaller = (640.0, 560.0);
        shot.frames(smaller, 1, Vec::new());
        shot.image().write_ppm(&dir.join("resize-live-640x560.ppm"));
    }

    #[test]
    fn interface_states() {
        let Some(dir) = shots_dir() else {
            return;
        };
        let save = |shot: &Shot, name: &str| {
            shot.image()
                .write_ppm(&dir.join(format!("state-{name}.ppm")));
        };
        let size = (1024.0, 640.0);

        let mut shot = Shot::new(true);
        shot.frames(size, 6, Vec::new());
        save(&shot, "welcome");

        let mut shot = Shot::new(true);
        shot.gui
            .app
            .handle(Command::ChooseRoot(PathBuf::from("/home/u")));
        shot.frames(size, 6, Vec::new());
        save(&shot, "ready");

        for (label, name) in [
            ("Options", "options"),
            ("Filters", "filters"),
            ("Menu", "menu"),
        ] {
            let mut shot = Shot::new(true);
            shot.scan(size);
            let at = shot.find_text(label).expect("button is painted");
            shot.click(size, at);
            save(&shot, name);
        }

        let mut shot = Shot::new(true);
        shot.scan(size);
        shot.gui.show_report = true;
        shot.frames(size, 6, Vec::new());
        save(&shot, "report");

        let narrow = (600.0, 800.0);
        let mut shot = Shot::new(true);
        shot.scan(narrow);
        let at = shot.find_text("Search").expect("search button");
        shot.click(narrow, at);
        save(&shot, "narrow-search");
    }
}
