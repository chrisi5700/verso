//! The Verso application window.

mod code;
mod command;
mod document;
mod palette;
mod project;
mod status;
mod theme;
mod tree;
mod window;

pub use command::Command;
pub use window::VersoWindow;

use gpui::{
    App, AppContext, AssetSource, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use std::borrow::Cow;
use verso_git::Repository;

/// Opens the main window and runs until it is closed.
pub fn run(repository: Repository) {
    gpui_platform::application()
        .with_assets(assets())
        .run(move |cx: &mut App| {
            init(cx);
            let bounds = Bounds::centered(None, size(px(1600.), px(1000.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(window::title(&repository).into()),
                    ..TitlebarOptions::default()
                }),
                app_id: Some("verso".into()),
                ..WindowOptions::default()
            };
            cx.open_window(options, |window, cx| {
                cx.new(|cx| VersoWindow::new(repository, window, cx))
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}

/// The icons.
pub fn assets() -> impl AssetSource {
    gpui_kit_assets::AllAssets
}

/// Sets up fonts, colours and shortcuts.
pub fn init(cx: &mut App) {
    let fonts: [&'static [u8]; 4] = [
        include_bytes!("../assets/fonts/Inter-Regular.ttf"),
        include_bytes!("../assets/fonts/Inter-Medium.ttf"),
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.map(Cow::Borrowed).into())
        .expect("the bundled fonts are valid");
    gpui_component::init(cx);
    theme::apply(cx);
    command::bind_defaults(cx);
    palette::bind_keys(cx);
}
