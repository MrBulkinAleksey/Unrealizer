use std::path::PathBuf;

use eframe::egui;

fn main() -> eframe::Result<()> {
    unrealizer_viewer::diagnostics::init_logging();
    unrealizer_viewer::diagnostics::install_panic_hook();
    // Optional argument: a folder to browse or a file to open.
    let start = std::env::args_os().nth(1).map(PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Unrealizer")
            .with_app_id("unrealizer-viewer")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Unrealizer",
        options,
        Box::new(move |cc| Ok(Box::new(unrealizer_viewer::ViewerApp::new(cc, start)))),
    )
}
