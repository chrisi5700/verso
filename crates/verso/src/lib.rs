//! The Verso application window.

mod agent;
mod branches;
mod breakpoints;
mod builds;
mod by_name;
mod by_purpose;
mod chat_files;
mod chats;
mod choices;
mod code;
mod command;
mod comments;
mod commit;
mod compare;
mod debug;
mod disk;
mod document;
mod edit;
mod explain;
mod files;
mod find;
mod frame;
mod html_view;
mod ignored;
mod images;
mod jobs;
mod keyring;
mod language;
mod letters;
mod map;
mod map_layout;
mod markdown;
mod math;
mod media;
mod model_settings;
mod new_commit;
mod no_git;
mod palette;
mod paths;
mod project;
mod prompts;
mod purpose;
mod queue_panel;
mod recent;
mod remote;
mod rendered;
mod review;
mod reviewed;
mod runs;
mod search;
mod settings;
mod settings_page;
mod shells;
mod sources;
mod statistics;
mod tabs;
mod terminal;
mod theme;
mod times;
mod tree;
mod usage;
mod vers_view;
mod watch;
mod window;
mod workspaces;

pub use command::Command;
pub use prompts::set_prompts;
pub use window::VersoWindow;
pub use workspaces::Workspaces;

use gpui::{
    App, AppContext, AssetSource, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use gpui_kit_assets::AllAssets;
use std::borrow::Cow;
use std::path::PathBuf;
use verso_git::Repository;

/// Opens the main window and runs until it is closed.
pub fn run(repository: Repository) {
    // Later there may be another version in its place.
    let _ = agent::relay_program();
    gpui_platform::application()
        .with_assets(assets())
        .run(move |cx: &mut App| {
            init(settings::default_path(), cx);
            set_prompts(cx);
            usage::keep_history(cx);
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
                cx.new(|cx| Workspaces::new(repository, window, cx))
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
    Assets
}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == chats::CLAUDE_ICON {
            let icon = include_bytes!("../assets/icons/claude.svg");
            return Ok(Some(Cow::Borrowed(icon)));
        }
        if path == chats::CODEX_ICON {
            let icon = include_bytes!("../assets/icons/codex.png");
            return Ok(Some(Cow::Borrowed(icon)));
        }
        AllAssets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

/// Sets up fonts and reads the settings, or uses the default ones if there is
/// no path.
pub fn init(settings: Option<PathBuf>, cx: &mut App) {
    // Windows shows notifications only of programs with a name.
    cx.set_app_identity("dev.verso.Verso", "Verso");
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
    settings::init(settings, cx);
    recent::init(cx);
    builds::init(cx);
    queue_panel::init(cx);
    remote::init(cx);
    palette::bind_keys(cx);
    choices::bind_keys(cx);
    edit::bind_keys(cx);
    terminal::bind_keys(cx);
}
