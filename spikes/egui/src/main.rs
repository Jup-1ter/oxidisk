//! egui/eframe prototype for the GUI framework spike (throwaway).

mod app;
mod tree_view;
mod treemap;

use eframe::egui;
use std::time::Instant;

/// `--renderer glow|wgpu` (default glow).
fn renderer_from_args(args: &[String]) -> eframe::Renderer {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = match a.strip_prefix("--renderer=") {
            Some(v) => Some(v.to_owned()),
            None if a == "--renderer" => it.next().cloned(),
            None => None,
        };
        match value.as_deref() {
            #[cfg(feature = "wgpu")]
            Some("wgpu") => return eframe::Renderer::Wgpu,
            Some("glow") | None => {}
            Some(other) => eprintln!("unknown or not compiled renderer {other:?}, using glow"),
        }
    }
    eframe::Renderer::Glow
}

fn main() -> eframe::Result {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bench_args = common::parse_args(args.iter().cloned());
    let renderer = renderer_from_args(&args);

    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Disk Analyzer spike (egui)")
            .with_app_id("disk-analyzer-spike-egui")
            .with_inner_size([common::PROTOCOL_WINDOW.0, common::PROTOCOL_WINDOW.1]),
        renderer,
        ..Default::default()
    };
    if bench_args.bench {
        // Do not let the swap interval cap the frame rate while benchmarking.
        options.glow_options.vsync = false;
        // Same present policy as iced (`vsync: false`): no vsync wait.
        #[cfg(feature = "wgpu")]
        {
            options.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
        }
    }

    eframe::run_native(
        "disk-analyzer-spike-egui",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::SpikeApp::new(
                cc,
                bench_args,
                started,
                format!("{renderer:?}"),
            )))
        }),
    )
}
