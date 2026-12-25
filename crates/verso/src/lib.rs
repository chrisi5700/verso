//! The Verso application window.

mod code;
mod document;
mod project;
mod status;
mod theme;
mod tree;
mod window;

pub use window::{Files, Layout, Mode, Tab, VersoWindow};

use gpui::{
    App, AppContext, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use std::borrow::Cow;
use verso_git::Repository;

/// Opens the main window and runs until it is closed.
pub fn run(repository: Repository) {
    gpui_platform::application().run(move |cx: &mut App| {
        init(cx);
        let bounds = Bounds::centered(None, size(px(1600.), px(1000.)), cx);
        let name = repository.root().file_name().unwrap_or_default();
        let title = format!("{} - Verso", name.to_string_lossy());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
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

/// Loads fonts and key bindings.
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
    let quit = if cfg!(target_os = "macos") {
        "cmd-q"
    } else {
        "ctrl-q"
    };
    cx.bind_keys([
        KeyBinding::new("f7", window::NextChange, None),
        KeyBinding::new("shift-f7", window::PreviousChange, None),
        KeyBinding::new("alt-o", window::ToggleOldCode, None),
        KeyBinding::new(quit, window::Quit, None),
    ]);
}
