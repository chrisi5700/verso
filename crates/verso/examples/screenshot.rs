//! Draws the window without showing it, and saves what it looks like:
//!
//! ```text
//! cargo run -p verso --example screenshot -- <repository> <output directory> [file]
//! ```

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use gpui::{AppContext, HeadlessAppContext, px, size};
    use std::path::PathBuf;
    use std::sync::Arc;
    use verso::{Files, Layout, Mode, Tab, VersoWindow};

    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (repository, output) = match args.as_slice() {
        [repository, output, ..] => (repository, output),
        _ => return Err("usage: screenshot <repository> <output directory> [file]".into()),
    };
    std::fs::create_dir_all(output)?;
    let repository = verso_git::Repository::discover(repository)?;

    let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });
    cx.update(verso::init);
    let window = cx.open_window(size(px(1600.), px(1000.)), |window, cx| {
        cx.new(|cx| VersoWindow::new(repository, window, cx))
    })?;
    cx.run_until_parked();
    if let Some(file) = args.get(2) {
        window.update(&mut cx, |view, _, cx| {
            let path = verso_core::RepoPath::new(file.as_os_str().as_encoded_bytes());
            view.open_path(&path, cx);
        })?;
    }

    type Step = fn(&mut VersoWindow, &mut gpui::Context<VersoWindow>);
    let steps: [(&str, Step); 9] = [
        ("1-below", |_, _| {}),
        ("2-next", |view, cx| view.move_change(true, cx)),
        ("3-in-place", |view, cx| view.set_mode(Mode::InPlace, cx)),
        ("4-swapped", |view, cx| view.toggle_old_code(cx)),
        ("5-unfolded", |view, cx| view.set_mode(Mode::Unfolded, cx)),
        ("6-status", |view, cx| view.set_tab(Tab::Status, cx)),
        ("7-both", |view, cx| {
            view.set_tab(Tab::Code, cx);
            view.set_layout(Layout::Both, cx);
        }),
        ("8-tree", |view, cx| view.show_files(Files::Tree, cx)),
        ("9-all-files", |view, cx| view.show_files(Files::All, cx)),
    ];
    for (name, step) in steps {
        window.update(&mut cx, |view, _, cx| step(view, cx))?;
        // Scrolling to a row takes effect while drawing, so draw twice.
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
        let image = cx.capture_screenshot(window.into())?;
        image.save(output.join(format!("{name}.png")))?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Offscreen screenshots are only set up on Linux.");
}
