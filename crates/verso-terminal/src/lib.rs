//! A terminal. Programs run in it one after the other, and it knows what they
//! show, but not how that is drawn.

mod colors;
mod keys;
mod lines;
mod program;
mod screen;
mod shell;

pub use colors::Palette;
pub use keys::{Button, Held, Mouse, What};
pub use program::{Lent, Started};
pub use screen::{Cursor, Row, Shape, Span, Spot, Step, Style, View};
pub use shell::Kept;

use alacritty_terminal::event::Event;
use alacritty_terminal::term::TermMode;
use program::Program;
use screen::Screen;
use shell::{Mark, Shell};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How many lines of a shell are remembered.
const MOST_KEPT: usize = 1000;
/// A basic colour: bright black.
const MUTED: u8 = 8;

/// How much a terminal shows at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// Can be used from any thread. All clones are the same terminal.
#[derive(Clone)]
pub struct Terminal {
    screen: Arc<Mutex<Screen>>,
    program: Arc<Mutex<Program>>,
    /// Locked before the others.
    shell: Option<Arc<Mutex<Shell>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Terminal {
    /// For programs that end by themselves or are asked to.
    pub fn new(palette: Palette) -> Self {
        Self::with(palette, None)
    }

    /// For a shell, which only ends when its terminal is gone. It can go on
    /// from an earlier one.
    pub fn for_shell(palette: Palette, kept: Option<Kept>) -> Self {
        let output = kept.as_ref().map(|kept| kept.output.clone());
        let this = Self::with(palette, Some(Shell::new(kept)));
        if let Some(output) = output.filter(|output| !output.is_empty()) {
            this.show(&format!("{output}\n"));
            this.say("Restored. What ran here has ended.", Some(MUTED));
            if cfg!(windows) {
                // The system believes that the terminal is empty. This moves
                // what it shows up, out of its way.
                this.read(b"\x1b[2J\x1b[H");
            }
        }
        this
    }

    /// What is worth remembering of a shell. `None` for other programs.
    pub fn kept(&self) -> Option<Kept> {
        let shell = lock(self.shell.as_ref()?);
        let mut kept = shell.kept();
        if shell.shows_more() {
            let screen = lock(&self.screen);
            // An editor is not worth it.
            if !screen.mode().contains(TermMode::ALT_SCREEN) {
                kept.output = screen.with_colors(MOST_KEPT);
            }
        }
        // One that says nothing about itself.
        if shell.marks == 0
            && let Some(folder) = lock(&self.program).folder()
        {
            kept.folder = folder;
        }
        Some(kept)
    }

    /// Changes whenever a shell begins or ends a command.
    pub fn marks(&self) -> u64 {
        self.shell.as_ref().map_or(0, |shell| lock(shell).marks)
    }

    /// Takes in what a program writes.
    fn hear(&self, bytes: &[u8]) {
        let Some(shell) = &self.shell else {
            return self.read(bytes);
        };
        let mut shell = lock(shell);
        let mut from = 0;
        for (end, mark) in shell.find(bytes) {
            self.read(&bytes[from..end]);
            from = end;
            match mark {
                Mark::Prompt(folder) => {
                    shell.prompts(folder, || lock(&self.screen).with_colors(MOST_KEPT));
                }
                Mark::Run(command) => shell.runs(command),
            }
        }
        self.read(&bytes[from..]);
        let mode = lock(&self.screen).mode();
        if let Some(text) = shell.types(mode.contains(TermMode::BRACKETED_PASTE)) {
            self.write(keys::paste(&text, mode));
        }
    }

    fn with(palette: Palette, shell: Option<Shell>) -> Self {
        // Until it is drawn.
        let size = Size {
            columns: 120,
            rows: 30,
        };
        Self {
            screen: Arc::new(Mutex::new(Screen::new(palette, size))),
            program: Arc::new(Mutex::new(Program::new(size, shell.is_some()))),
            shell: shell.map(|shell| Arc::new(Mutex::new(shell))),
        }
    }

    /// Runs a program to its end. Returns whether it succeeded, and does not
    /// start it once the terminal was stopped. `heard` is called with every
    /// bit of output, and gets the lines that were completed by it.
    pub fn run(
        &self,
        command: &Command,
        heard: &mut dyn FnMut(Vec<String>),
    ) -> Result<bool, String> {
        let started = self.start(command)?;
        Ok(started.is_some_and(|started| started.show(heard)))
    }

    /// Only starts a program. Fails if that was not possible, and returns
    /// `None` if the terminal was stopped already.
    pub fn start(&self, command: &Command) -> Result<Option<Started>, String> {
        program::start(self, command)
    }

    /// Lets a program use it that something else starts, such as a debugger.
    /// `None` where that is not possible.
    pub fn lend(&self, heard: impl FnMut(Vec<String>) + Send + 'static) -> Option<Lent> {
        program::lend(self, heard)
    }

    /// Shows output that arrived in another way than through the terminal.
    pub fn show(&self, output: &str) {
        let ends = output.replace("\r\n", "\n").replace('\n', "\r\n");
        self.read(ends.as_bytes());
    }

    /// Writes a line of its own, in one of the 16 basic colours.
    pub fn say(&self, text: &str, color: Option<u8>) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        let text = match color {
            Some(color) => format!("\x1b[38;5;{color}m{text}\x1b[0m\r\n"),
            None => format!("{text}\r\n"),
        };
        lock(&self.screen).read(text.as_bytes());
    }

    /// Shows output, and answers what the program asks the terminal.
    fn read(&self, bytes: &[u8]) {
        let events = lock(&self.screen).read(bytes);
        self.answer(events);
    }

    fn answer(&self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::PtyWrite(text) => self.write(text),
                Event::ColorRequest(index, answer) => {
                    let color = lock(&self.screen).color(index);
                    self.write(answer(color));
                }
                _ => {}
            }
        }
    }

    /// Asks the program to end, and ends it if it does not. Nothing starts
    /// after this.
    pub fn stop(&self) {
        program::stop(&self.program);
    }

    pub fn is_stopped(&self) -> bool {
        lock(&self.program).is_stopped()
    }

    /// Whether a program reads what is typed.
    pub fn is_running(&self) -> bool {
        lock(&self.program).is_running()
    }

    /// Whether the shell runs something. Where that is unknown, it might.
    pub fn is_busy(&self) -> bool {
        lock(&self.program).is_busy()
    }

    pub fn resize(&self, size: Size) {
        let size = Size {
            columns: size.columns.max(2),
            rows: size.rows.max(1),
        };
        if lock(&self.screen).resize(size) {
            lock(&self.program).resize(size);
        }
    }

    /// Sends something to the program. It is lost if none runs.
    fn write(&self, bytes: impl Into<Vec<u8>>) {
        lock(&self.program).write(bytes.into());
    }

    /// Types text, and shows the end of the output.
    pub fn type_text(&self, text: &str) {
        lock(&self.screen).show_end();
        self.write(text);
    }

    /// Presses a key that is not text. Returns whether it means anything.
    pub fn press_key(&self, key: &str, text: Option<&str>, held: Held) -> bool {
        let mode = lock(&self.screen).mode();
        let Some(bytes) = keys::encode(key, text, held, mode) else {
            return false;
        };
        lock(&self.screen).show_end();
        self.write(bytes);
        true
    }

    pub fn paste(&self, text: &str) {
        let mode = lock(&self.screen).mode();
        lock(&self.screen).show_end();
        self.write(keys::paste(text, mode));
    }

    /// Tells the program whether the terminal has the focus, if it asked.
    pub fn set_focused(&self, on: bool) {
        if let Some(bytes) = keys::focus(on, lock(&self.screen).mode()) {
            self.write(bytes);
        }
    }

    /// Passes on what the mouse does. Returns whether the program wants it.
    pub fn use_mouse(&self, mouse: Mouse) -> bool {
        let mode = lock(&self.screen).mode();
        if !keys::wants_mouse(mode) {
            return false;
        }
        if let Some(bytes) = keys::mouse(mouse, mode) {
            self.write(bytes);
        }
        true
    }

    /// Turns the wheel by a number of lines, up if it is positive.
    pub fn scroll(&self, lines: i32, row: usize, column: usize, held: Held) {
        let mode = lock(&self.screen).mode();
        match keys::wheel(lines, row, column, held, mode) {
            Some(bytes) => self.write(bytes),
            None => lock(&self.screen).scroll(lines),
        }
    }

    /// Shows the output from so many lines before its end on.
    pub fn scroll_to(&self, offset: usize) {
        lock(&self.screen).scroll_to(offset);
    }

    /// Shows the first line with this text. Returns whether there is one.
    pub fn scroll_to_line(&self, text: &str) -> bool {
        lock(&self.screen).scroll_to_line(text)
    }

    pub fn set_palette(&self, palette: Palette) {
        lock(&self.screen).palette = palette;
    }

    pub fn view(&self) -> View {
        lock(&self.screen).view()
    }

    /// What the program calls the window.
    pub fn title(&self) -> Option<String> {
        lock(&self.screen).title.clone()
    }

    /// Everything that is still known, in lines as they were written.
    pub fn text(&self) -> Vec<String> {
        lock(&self.screen).text()
    }

    /// Starts to select, by words after two clicks and by lines after three.
    pub fn select(&self, spot: Spot, clicks: usize) {
        lock(&self.screen).select(spot, clicks);
    }

    pub fn extend_selection(&self, spot: Spot) {
        lock(&self.screen).extend_selection(spot);
    }

    pub fn select_all(&self) {
        lock(&self.screen).select_all();
    }

    pub fn deselect(&self) {
        lock(&self.screen).deselect();
    }

    pub fn selected_text(&self) -> Option<String> {
        lock(&self.screen).selected_text()
    }

    /// Selects a match. Returns its number, starting at one, and how many
    /// there are.
    pub fn find(&self, query: &str, match_case: bool, step: Step) -> Option<(usize, usize)> {
        lock(&self.screen).find(query, match_case, step)
    }
}
