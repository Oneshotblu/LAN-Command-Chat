//! LAN Command Chat for Android.
//!
//! The phone app is the same program as the Windows version: the same core library
//! (discovery, end-to-end encrypted messaging, history) and the same screens, shown
//! in the phone layout. It works only on local Wi-Fi: traffic is bound to the Wi-Fi
//! network and nothing goes over mobile data.

#[path = "../../src/ui/mod.rs"]
#[allow(dead_code)]
mod ui;

use winit::platform::android::activity::AndroidApp;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("LANCommandChat"),
    );
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));

    // Visible area (excludes system bars and the on-screen keyboard).
    let rect_app = app.clone();
    lancc::android::set_visible_rect_source(move || {
        let r = rect_app.content_rect();
        Some([r.left, r.top, r.right, r.bottom])
    });

    let opts = ui::app::Options { mobile: true, data_dir: app.internal_data_path(), ..Default::default() };
    let native = eframe::NativeOptions { android_app: Some(app), renderer: eframe::Renderer::Glow, ..Default::default() };
    if let Err(e) =
        eframe::run_native(lancc::APP_NAME, native, Box::new(move |cc| Ok(Box::new(ui::app::App::new(cc, opts)))))
    {
        log::error!("LAN Command Chat stopped: {e}");
    }
}
