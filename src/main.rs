mod app;
mod audiosink;
//mod audiosink2;
mod audiosource;
//mod audiosource2;
mod config;
mod constants;
mod downstream;
mod pluto;
mod ssbmodem;
mod upstream;
mod usbptt;
mod omnirig;
mod comptt;
mod keepalive;
//mod keepalive2;

use egui::{FontData, FontDefinitions, FontFamily};

use app::SdrApp;

fn main() -> eframe::Result {
    env_logger::init(); // Log to stderr (if you run with `RUST_LOG=debug`).

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 550.0])
            .with_min_inner_size([1400.0, 550.0])
            .with_icon(
                // NOTE: Adding an icon is optional
                eframe::icon_data::from_png_bytes(
                    &include_bytes!("../assets/Satellite_icon.png")[..],
                )
                .expect("Failed to load icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "DOSAAF-85 SDR by R2AJP",
        native_options,
        Box::new(|cc| {
            // Load custom font on startup
            setup_custom_fonts(&cc.egui_ctx);
            Ok(Box::new(SdrApp::new(cc)))
        }),
    )
}

// добавляем 7 сегментный шрифт
fn setup_custom_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Load your custom font (from file or embedded data)
    fonts.font_data.insert(
        "DSEG7Classic".to_owned(),
        FontData::from_static(include_bytes!("../assets/DSEG7Classic-BoldItalic.ttf")).into(),
    );

    // create a new family
    fonts
        .families
        .entry(FontFamily::Name("DSEG7Classic".into()))
        .or_default()
        .push("DSEG7Classic".to_owned());

    // Tell egui to use these fonts
    ctx.set_fonts(fonts);
}
