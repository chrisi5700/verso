<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="crates/verso/assets/logo/verso-dark.svg">
    <img src="crates/verso/assets/logo/verso-light.svg" alt="Verso" width="380">
  </picture>
</h1>

An IDE for working with coding agents. Claude Code or Codex writes in one half
of the window, and you read, question, edit, run and debug the result in the
other.

Agents write code faster than anyone can review it, so Verso puts reading
first. It is a native program written in Rust, meant to stay quick in
repositories with a million lines.

> Verso is young. It is developed on Linux, inside itself, and also used on
> Windows. It should run on macOS, but has not been tried there yet.

## What you can do with it

### Review what an agent wrote

- **Read whole functions, not scraps of a diff.** In Rust and C++, a change is
  shown inside its full function. Old code appears below it, in its place or
  only when you unfold it.
- **Sort changes by purpose.** If one change set does three things, see it as
  three groups, such as "tabs for chats" and "store the key".
- **See three things apart:** what is not committed, what the pull request
  changes compared with the branch it goes into, and what each commit did.
- **Commit from beside the code.** Tick the files, write a message, done.
- **Tick off what you have read.** The marks survive when lines move or when
  the change is committed.
- **Comment on lines** and send all comments to the agent together.
- **Look at any commit, or a whole branch or pull request**, without checking
  it out.

### Work with agents

- **Claude and Codex side by side**, each chat in its own tab. Choose the model,
  effort and permissions while they work, use your installed skills, and pick up
  earlier chats, including those from a terminal.
- **Ask on the side.** Fork a chat to ask "why not the other library?". The fork
  knows everything the agent knows, and the main chat stays clean.
- **Agents that help each other.** Let one start another in a different
  worktree, such as to fix a UI bug while you carry on. It reports back when it
  is done, and you can read along.
- **Commands in plain words.** Press Explain on a step to learn what that long
  shell script does.
- **One build at a time.** Heavy commands of all agents wait in a queue, so three
  builds never fight over your memory. See what runs, drag what matters to the
  front, or give a worktree a star. What you run yourself goes first.
- **Know when you are needed.** You get a notification if an agent out of view
  stops, fails or asks something.
- Queue messages, paste screenshots, and read formulas and Markdown properly
  rendered.

### Watch them work

- **A small world for the time in between.** Open a `.vers` file, and every chat
  is somebody in a little house who reads, writes, waits in the queue or needs
  you. A click leads to the chat. Commits and tokens buy furniture and hats, and
  your pull requests become works of art for a museum.

### See all branches at once

- **No repository yet?** Any folder can be opened, and gets one at the press of a
  button.
- **A map of your branches** shows what builds on what, where the worktrees are
  and which branches will conflict.
- **Drag a branch onto a worktree** to check it out. Every worktree keeps its own
  files, chats and terminals, and its agents go on when you look elsewhere.
- **Commit, push, merge and rebase** from the map. A merge that would conflict
  changes nothing, and an action that would lose work is refused or asks first.
- **Pull requests from GitHub** with their checks, reviews and comments. Create
  and merge them here too.

### Write, run and debug

- **An editor** with tabs, find and replace, highlighting for about 30 languages,
  and search for files, symbols and text. Markdown and HTML can be shown as
  pages.
- **PDF files**, with the old pages beside the new ones they belong to, and marks
  where something looks different.
- **Pictures and 3D models** (STEP, IGES, STL, OBJ, glTF), with the old version
  beside or under the new one.
- **Go to definition, references and callers.** Results by name fill in for the
  first two while a language server is still loading.
- **Run a test or program from its line**, with Cargo, CMake (including presets)
  and Python. Errors in the output link to the code, and one click sends the
  output to the agent.
- **Debug it the same way**, with breakpoints, stepping, variables and the call
  stack. You can also attach to a program that already runs.
- **A real terminal** for everything else. Your shells are back after a restart,
  with the last command ready to run again.

## Getting around

| Keys | |
| --- | --- |
| `Ctrl+Shift+P` | Search every action and see its shortcut |
| `Ctrl+P` | Open a file |
| `Ctrl+T` | Go to a symbol |
| `Ctrl+I` | Write to the agent |
| `Alt+I` | Ask on the side |
| `Alt+C` | Comment on code |
| `Alt+R` | Mark a change as reviewed |
| `Ctrl+Alt+C` | Commit |
| `Ctrl+Shift+B` | Show branches and worktrees |
| `Ctrl+Shift+R` | Run a program, test or command |

On macOS, use `Cmd` instead of `Ctrl`. Shortcuts, fonts and themes can be changed
in the settings (`Ctrl+,`). Many well-known themes are built in, and those made
for Visual Studio Code work too.

## Start it

With a current stable Rust and a C++ compiler:

```sh
cargo install --locked --path crates/verso
verso path/to/project
```

Verso uses what you already have. Everything here is optional and adds a part:

| Install | To get |
| --- | --- |
| `claude` or `codex`, signed in | Agents |
| `gh`, signed in | Pull requests |
| `rust-analyzer`, `clice` (C and C++) | Exact definitions, references and callers. Others can be added in the settings file |
| LLDB, GDB or debugpy | Debugging Rust, C, C++ and Python |
| A key from [OpenRouter](https://openrouter.ai) | Changes by purpose, explained steps, and a better eye for heavy commands |

## What leaves your computer

Agents send code to Anthropic or OpenAI, as they do in a terminal. Verso itself
sends code to OpenRouter only if you add a key and allow it for the project. The
key is kept in the keyring of your system.

## More

- [`AGENTIC_IDE_SPEC.md`](AGENTIC_IDE_SPEC.md) describes how each part should
  behave.
- [`TODO.md`](TODO.md) lists what is done, what is missing and what is known to
  be broken.

## License

Free to use, change and share, also at work. Selling Verso or a product made
from it costs three daily prayers for Chris and family, after the example of the
Fuggerei in Augsburg. The details are in [`LICENSE.md`](LICENSE.md).
