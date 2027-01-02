//! Vers: who works in Verso, as helpers in a little house. `verso-vers` knows
//! what there is and draws it. Here it gets the chats and the queue, and the
//! file that remembers what the user has earned, bought and arranged.

mod collect;
mod file;
mod panel;
mod view;

pub(crate) use view::{VersView, is_vers};

use crate::search::repo_path;
use crate::settings;
use crate::window::{VersoWindow, warn};
use crate::workspaces::Workspaces;
use gpui::{App, Context, Global, PathPromptOptions, Task, WeakEntity, Window, WindowId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use verso_vers::{Files, Library};

/// The chats of each window.
#[derive(Default)]
struct Houses(HashMap<WindowId, WeakEntity<Workspaces>>);

impl Global for Houses {}

/// Lets the worlds that this window shows know who works in it.
pub(crate) fn note_window(workspaces: WeakEntity<Workspaces>, window: &Window, cx: &mut App) {
    let houses = &mut cx.default_global::<Houses>().0;
    houses.retain(|_, known| known.upgrade().is_some());
    houses.insert(window.window_handle().window_id(), workspaces);
}

fn workspaces(window: &Window, cx: &App) -> Option<gpui::Entity<Workspaces>> {
    let houses = cx.try_global::<Houses>()?;
    houses.0.get(&window.window_handle().window_id())?.upgrade()
}

/// All models. Reads them if that was not done yet, which takes a moment.
/// `stamp` is that of the files.
fn library(files: &Files, stamp: u64) -> Result<Arc<Library>, String> {
    static LAST: Mutex<Option<(u64, Arc<Library>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, library)) = last
        .as_ref()
        .filter(|(known, library)| *known == stamp && library.files == *files)
    {
        return Ok(library.clone());
    }
    let library = Arc::new(Library::load(files)?);
    *last = Some((stamp, library.clone()));
    Ok(library)
}

/// The world that collects what the user does, if there is one.
pub(crate) fn own_file(cx: &App) -> Option<PathBuf> {
    let file = &settings::get(cx).vers_file;
    (!file.is_empty()).then(|| file.into())
}

fn use_file(path: &Path, cx: &mut App) {
    let path = path.display().to_string();
    settings::set(None, "vers-file", Some(path.into()), cx);
}

/// Asks where a new world should be, and makes it. It is used from then on.
pub(crate) fn new_world(window: &mut Window, cx: &mut App) -> Task<Option<PathBuf>> {
    let folder = dirs::document_dir().or_else(dirs::home_dir);
    let chosen = cx.prompt_for_new_path(&folder.unwrap_or_default(), Some("home.vers"));
    window.spawn(cx, async move |cx| {
        let path = match chosen.await {
            Ok(Ok(Some(path))) => path,
            // Nothing was chosen.
            _ => return None,
        };
        let path = match view::is_vers(&path.display().to_string()) {
            true => path,
            false => path.with_added_extension("vers"),
        };
        // One that is there already is a world too. It stays as it is.
        let mut options = std::fs::File::options();
        let made = options.append(true).create(true).open(&path);
        // Fails only if the window has closed.
        cx.update(|window, cx| match made {
            Ok(_) => {
                use_file(&path, cx);
                Some(path)
            }
            Err(error) => {
                let title = "The world could not be made there";
                warn(title, &error.to_string(), window, cx);
                None
            }
        })
        .ok()?
    })
}

/// Asks for a world that is there already.
pub(crate) fn choose_world(cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Use".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = chosen.await
            && let Some(path) = paths.first()
        {
            cx.update(|cx| use_file(path, cx));
        }
    })
    .detach();
}

impl VersoWindow {
    /// Shows the user's world, or makes one.
    pub(crate) fn open_vers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = own_file(cx) else {
            let made = new_world(window, cx);
            cx.spawn(async move |this, cx| {
                let Some(path) = made.await else {
                    return;
                };
                // Fails only if the window has closed.
                let _ = this.update(cx, |this, cx| this.show_world(&path, cx));
            })
            .detach();
            return;
        };
        self.show_world(&path, cx);
    }

    fn show_world(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (path, outside) = repo_path(self.repository.root(), path);
        self.go_to_file(path, outside, cx);
    }
}
