//! Draws the window without showing it, and saves what it looks like:
//!
//! ```text
//! cargo run -p verso --example screenshot -- <repository> <output directory> [file [settings]]
//! ```

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use gpui::{AppContext, HeadlessAppContext, px, size};
    use std::path::PathBuf;
    use std::sync::Arc;
    use verso::{Command, VersoWindow};

    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (repository, output) = match args.as_slice() {
        [repository, output, ..] => (repository, output),
        _ => {
            return Err(
                "usage: screenshot <repository> <output directory> [file [settings]]".into(),
            );
        }
    };
    std::fs::create_dir_all(output)?;
    let repository = verso_git::Repository::discover(repository)?;

    let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(verso::assets()), || {
        gpui_platform::current_headless_renderer()
    });
    cx.update(|cx| {
        verso::init(args.get(3).cloned(), cx);
        verso::set_prompts(cx);
    });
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

    // Stops at the first change, if that is in something that can be debugged.
    let debugs = window.update(&mut cx, |view, window, cx| {
        view.run(Command::LayoutCode, window, cx);
        view.run(Command::NextChange, window, cx);
        view.run(Command::PreviousChange, window, cx);
        view.run(Command::ToggleBreakpoint, window, cx);
        view.run(Command::ShowBreakpoints, window, cx);
        let can = view.can_run(Command::DebugHere, cx);
        view.run(Command::DebugHere, window, cx);
        can
    })?;
    if debugs {
        let mut stopped = false;
        for _ in 0..400 {
            cx.run_until_parked();
            cx.advance_clock(std::time::Duration::from_millis(50));
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
            std::thread::sleep(std::time::Duration::from_millis(20));
            let now = window.update(&mut cx, |view, _, cx| view.can_run(Command::StepOver, cx))?;
            if stopped {
                break;
            }
            if now {
                stopped = true;
                // Its values are read now.
                std::thread::sleep(std::time::Duration::from_millis(700));
            }
        }
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
        let image = cx.capture_screenshot(window.into())?;
        image.save(output.join("16-debugger.png"))?;
        window.update(&mut cx, |view, window, cx| {
            view.run(Command::EditBreakpoint, window, cx);
        })?;
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
        let image = cx.capture_screenshot(window.into())?;
        image.save(output.join("17-breakpoint.png"))?;
        window.update(&mut cx, |view, window, cx| {
            view.run(Command::StopRun, window, cx);
            view.run(Command::ToggleOutput, window, cx);
            view.run(Command::ToggleBreakpoint, window, cx);
        })?;
    }
    window.update(&mut cx, |view, window, cx| {
        view.run(Command::ShowStatistics, window, cx);
    })?;
    // The chats of a month take a moment to read.
    for _ in 0..10 {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    let image = cx.capture_screenshot(window.into())?;
    image.save(output.join("18-statistics.png"))?;
    window.update(&mut cx, |view, window, cx| {
        view.run(Command::CloseTab, window, cx);
    })?;
    let steps: [(&str, Command); 13] = [
        ("1-start", Command::LayoutCode),
        ("2-next", Command::NextChange),
        ("3-in-place", Command::OldCodeInPlace),
        ("4-swapped", Command::ToggleOldCode),
        ("5-unfolded", Command::OldCodeUnfolded),
        ("6-tree", Command::ChangesAsTree),
        ("7-all-files", Command::ShowFiles),
        ("8-status", Command::ShowGitStatus),
        ("9-settings", Command::OpenSettings),
        ("10-map", Command::ShowBranches),
        ("11-agent", Command::LayoutBoth),
        ("12-go-to-file", Command::GoToFile),
        ("13-commands", Command::SearchCommands),
    ];
    for (name, command) in steps {
        window.update(&mut cx, |view, window, cx| view.run(command, window, cx))?;
        // Scrolling to a row takes effect while drawing, so draw twice.
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
        let image = cx.capture_screenshot(window.into())?;
        image.save(output.join(format!("{name}.png")))?;
    }
    window.update(&mut cx, |view, window, cx| {
        view.run(Command::LayoutCode, window, cx);
        view.run(Command::NewTerminal, window, cx);
    })?;
    // The first drawing gives it its size, and the shell needs a moment.
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    let image = cx.capture_screenshot(window.into())?;
    image.save(output.join("15-terminal.png"))?;
    cx.update_window(window.into(), |_, window, cx| {
        let detail = format!("This deletes the folder {}.", "/a/long/path".repeat(8));
        let answers = ["Remove", "Cancel"];
        // Nobody answers.
        drop(window.prompt(
            gpui::PromptLevel::Warning,
            "Remove the worktree?",
            Some(&detail),
            &answers,
            cx,
        ));
        window.draw(cx).clear(cx);
    })?;
    let image = cx.capture_screenshot(window.into())?;
    image.save(output.join("14-question.png"))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Offscreen screenshots are only set up on Linux.");
}
