# To do

What to build next, in order. `AGENTIC_IDE_SPEC.md` says how each part should
behave; the stories are given in brackets.

## 1. Actions (US15)

Everything below hangs off this, so it comes first.

- [x] One list of every action, with its name, group, shortcut and whether it
      is available now. Buttons, menus and search all read from it. It is in
      `crates/verso/src/command.rs`.
- [x] Ctrl+Shift+P: search all actions and run one.
- [x] Ctrl+P: open a file by typing part of its name, in the same popup.
- [x] Menu bar: File, Edit, View, Go.
- [x] Selection menu.
- [ ] Run menu, once there is something to run.
- [x] Dividers between related items in the View menu.
- [x] Hints over buttons that name the action and its current shortcut.

## 2. Window

- [x] Sidebar of icons for files and Git changes.
- [x] Search icon, together with searching text (part 5).
- [x] File icons in the lists, trees and tabs.
- [x] Take "Compare with" out of the toolbar.
- [x] Horizontal scroll bar for long lines.
- [x] Vertical scroll bars.
- [ ] Until the agent has said what it offers, its model and permissions are
      shown by their raw names, such as `claude-opus-5-6` and `auto`.
- [x] A logo, and an icon on Windows.
- [ ] Icons on Linux, which take a desktop entry, and on macOS.

## 3. Settings (US15)

- [x] A settings file and a page to edit it, applied without a restart.
- [x] Font family and size, for code and for the interface.
- [x] Themes. Dark, light and system, and any colour can be
      replaced in the file.
- [x] Well-known themes built in, such as Gruvbox and Catppuccin.
- [x] Themes made for Visual Studio Code, from `themes` beside the settings.
- [ ] Themes made for Zed, and Base16 ones.
- [x] Where old code appears: below, in place or unfolded. Replaces the
      buttons above the code.
- [x] Unfold the old lines of one change in place with a click.
- [x] Shortcuts, with a warning when two actions share one.
- [x] Language servers: `[[server]]` entries as in
      `crates/verso-lang/servers.toml`, only in the file so far.

## 4. Editing (US14)

- [x] Select text with the mouse and keyboard, and copy it.
- [x] Context menu for code, files and tabs.
- [x] Text buffer with typing, cut, paste, undo and redo.
- [x] Save, and mark files that have unsaved edits.
- [x] Handle a file that changes on disk while it has unsaved edits.
- [x] Update highlighting and change marks while typing.
- [x] Highlight most languages, also inside each other, such as scripts in pages.
- [ ] Function ranges for languages other than Rust and C++.
- [x] Find and replace in the file.
- [x] Several files open in tabs.

## 5. Reading and review

- [x] Go to definition, references and callers, and back (US05, US13).
- [x] Definitions and references by name while a language server loads, then its
      exact answer. Servers start when a file is opened.
- [ ] Callers by name while a language server loads.
- [x] Search symbols and text (US05).
- [x] Mark reviewed, with marks that survive line shifts (section 4).
- [x] Watch for file changes instead of asking Git every two seconds.
- [x] Connect an agent (US06): Claude Code, with a queue, stopping, questions
      and usage. `replay-agent` plays back a recorded session without an account.
- [x] Markdown files rendered or as text. A file with changes opens as text.
- [x] HTML files too, drawn by Blitz. Scripts do not run and nothing is loaded
      from the web; a button opens the page in the browser.
- [ ] In rendered HTML: find, and parts that stay in place while scrolling
      (`position: sticky`), which Blitz cannot do yet.
- [ ] Keep the reader's place when switching between the two.
- [x] Show files that Git ignores with a button above the tree.
- [x] Make, rename, move, duplicate and delete files and folders in the tree
      (US13).
- [ ] Try the trash on Windows and macOS. The crate for it, `trash`, is no longer
      maintained; `disk.rs` is the only place that uses it.
- [ ] Pictures from the web and embedded ones in rendered Markdown.
- [ ] Colours that a formula sets itself.

## 6. More with the agent

- [x] Choose the model, effort and permissions while it runs. The lists come
      from the agent.
- [x] Installed skills: `/` at the start of a message.
- [x] Return to earlier chats, including those from a terminal. One that is
      still open elsewhere is continued as a copy.
- [x] Formulas in LaTeX, in answers, plans and Markdown files.
- [x] Select text across messages with the mouse.
- [x] Complete paths in messages, with `@` by name or as they are typed.
- [ ] The same while a queued message is edited.
- [x] Pictures in messages, pasted or dropped, shown small above the text.
- [x] Pictures that the agent looked at, shown small in their step.
- [x] The time beside every message and step, and how long a step has been
      running. Chats from a terminal have it as well.
- [ ] Codex: steps of chats from a terminal have no time, as only the turn has.
- [x] Several chats at once, each in a tab apart from the files.
- [ ] Ctrl+S in the message box puts the text aside as a draft, and Ctrl+S
      again brings it back, as in Claude Code's terminal interface. Elsewhere
      Ctrl+S still saves.
- [ ] Fix: reading Claude artifacts does not work.
- [ ] Show the pictures of chats that are returned to. Only their names are
      shown so far.
- [x] Comments on changes, sent to the agent together (US15).
- [x] What changed since the last review.
- [ ] What changed since the last message.
- [x] Side chats: fork the open chat to ask something without adding to it
      (US04).
- [ ] Put the code in view into a message as it is when sent, with the side of
      the comparison (US04). For now only the place is mentioned, and the agent
      reads the file as it is then.
- [ ] Send an answer from a side chat to its original. Agents that write to each
      other may replace this, so try that first.
- [x] What subagents are doing, each in its own tab (US08).
- [ ] Show the subagents of chats from a terminal. Their steps are left out.
- [x] Agents start each other, also in other worktrees, and send each other
      messages (US17).
- [ ] Let an agent make a new worktree for the one it starts.
- [x] Codex as a second agent, with its own colour. The + beside the
      chats offers both, and either can start the other.
- [ ] Codex: chats begun in a terminal cannot write to other agents, as it only
      takes tools when a chat begins.
- [x] Codex: its hook for the build queue on Windows.
- [ ] Before Verso is given to others: the terms of Anthropic and OpenAI for
      signing in, and permission for their logos. The one of Codex is shown
      without its white background, which OpenAI's rules may not allow.

## 7. Models over the network

Apart from the agent. `crates/verso-model` is the only part that knows
OpenRouter. Everything must also work without a model.

- [x] Settings: the key (kept in the system's keyring), one model that writes
      and one that decides, and which projects' code may be sent.
- [x] The calls themselves: write text, and decide between given answers.
- [x] Show what sorting the changes cost.
- [x] Show what all calls cost together, on the page with tokens and costs.
- [x] Show the tokens of all agents, and what they would cost at API prices.
- [x] Show them by day and by project.
- [x] Changes by purpose: one model proposes categories from the open chats,
      the other sorts the changes into them (US01).
- [x] Rank changes by relevance and role (US01). Sorting them by purpose does it.

## Remote control

A phone follows the chats over the user's Tailscale network
(`crates/verso-remote`, `remote.rs`, `workspaces/phone.rs`).

- [x] Pair a phone with a code, and remove it again.
- [x] A page with all chats: read, write, queue, stop, begin new ones, and
      answer questions. What is written without a connection is sent later, once.
- [x] Formulas look the same as on the computer.
- [x] Try it on a real phone.
- [x] Two reviews: questions with the same number, two Versos with the same
      devices, several tabs on the phone, connections that break off.
- [ ] Say so if the server stops by itself, such as with too many open files.
- [ ] Doing something twice is only prevented while Verso runs.
- [ ] Try it with the screen of the computer locked.
- [ ] Tell the phone when an agent stops or asks. This needs HTTPS, for which
      `tailscale serve` can get a certificate, and an icon and manifest.
- [ ] Show the changes of a worktree as diffs.
- [ ] Pictures from the phone.
- [ ] Wake the computer. Something else at home has to do that.

## Queue for heavy commands (US12)

- [x] Builds and tests of all agents run one after the other, also across
      several windows of Verso.
- [x] Find builds anywhere in a script, and ask the deciding model about what
      the rules do not know.
- [x] Say what an agent waits for, and let it run at once.
- [x] Commands that only wait hold up nobody, also not another Verso.
- [ ] Without a model that decides, an unknown command that waits still holds up
      the others.
- [ ] Release the turn of a server that runs in the background once it is built.
- [x] What the reader runs goes before everything that agents wait for.
- [x] Steps in a chat and its tab show what runs, waits or has not started.
- [x] A list of the queue: drag, run now, stop, and who needs the reader.
- [x] A star puts a worktree first.
- [x] How long commands usually take, and short names for them by a model (a
      setting, off at first).
- [ ] One order for several windows of Verso.
- [ ] Builds started from a terminal do not take part.

## Running programs and tests

- [x] One interface for build systems (`crates/verso-run`), with Cargo and CMake.
- [x] Run programs, tests and builds from a list, or any command.
- [x] Run a test, a module of tests or a program from its line.
- [x] Output with links to the code, and sending it to the agent.
- [x] Presets of CMake, and modes such as Debug and Release (Run > Preset or
      Mode). All worktrees of a project share the choice.
- [x] Configure CMake again, or from scratch (Run menu). A mode that is not
      ready is configured before something is run in it.
- [x] Set up Microsoft's compiler as its command prompt does, for presets that
      use Ninja.
- [x] Check that on a real Windows.
- [ ] Python, and others as they are needed.
- [ ] Arguments and environment variables for programs.
- [x] A real terminal for builds, programs, their input and any command
      (US18), in `crates/verso-terminal`. New ones start with the + beside the
      tabs.
- [x] Try the terminal on a real Windows.
- [x] Shells are there again after a restart, with folder, output, commands and
      what ran (`shells.rs`, and `shell.rs` in `verso-terminal`).
- [ ] The same for Fish, and try it with the PowerShell of a real Windows.
- [ ] Tell an idle shell from a busy one on Windows. For now closing always asks
      there.
- [x] A debugger through the debug adapter protocol (US19), in
      `crates/verso-debug` and `debug.rs`: breakpoints, stepping, variables and
      the call stack, with its state in the gutter.
      - [x] The file that Cargo and CMake built for a program or test, as
            `cargo run`, `cargo test` and `ctest` hide it.
      - [x] Definitions of debuggers in `debuggers.toml`, or as `[[debugger]]`
            in the settings file, and which of them are installed.
- [x] Python: run and debug files, and tests with pytest or unittest.
- [ ] Try debugpy, CodeLLDB and Delve. Only LLDB and GDB were installed when
      their definitions were written.
- [x] Try the debugger on a real Windows.
- [ ] Try the debugger on macOS.
- [ ] Debuggers that start sessions of their own for child processes, such as
      the one for JavaScript.
- [ ] Debugging all tests leaves out doctests of Rust, and settings of CTest such
      as `ENVIRONMENT_MODIFICATION` and `WILL_FAIL`.
- [ ] Show code that only the debugger has (`sourceReference`).

## 8. Branches, worktrees and pull requests (US16)

- [x] Folders without a repository can be opened, and get one with a button.
- [ ] Say what was wrong if Verso is started with a path that does not exist. On
      Windows nothing is shown at all.
- [x] A map of the branches, with the worktrees as tiles below it.
- [x] Conflicts with the branch below, predicted without touching anything.
- [x] Go to another worktree, with its own files, edits and chats.
- [x] Check out a branch by dragging it onto a worktree, or from a menu.
- [x] New worktrees, for an existing branch or a new one.
- [x] Show which commits still have to be pushed.
- [x] Remove a worktree.
- [x] Get the submodules of a new worktree, or the missing ones of any.
- [x] Make, rename and delete branches.
- [x] Commit chosen files or what is staged, and take the commit back.
- [x] Fetch, pull and push. Replacing what is on the remote asks first.
- [x] Show incoming commits, and fetch from time to time while the map is open.
- [x] Combine a branch that has new commits here and on the remote, and take
      over one whose commits were rewritten there.
- [ ] Say when incoming commits would touch uncommitted files.
- [x] Merge or rebase onto the base, and merge into it. A conflict changes
      nothing.
- [ ] Stash, and stage single changes.
- [ ] Propose a commit message with the writing model.
- [ ] Show the map before all conflicts are known. With 166 branches the first
      look takes 5 seconds; the usual 14 days take a third of one.
- [x] Pull requests from GitHub through `gh`: their text, checks, reviews and
      comments, and their changes in the review view once checked out.
- [x] Get the branch of a pull request that is not here, also from a fork.
- [x] Look at what a single commit changed, from the changes, the map or by
      searching for it, and step to the ones before and after it.
- [x] Show uncommitted files, the whole branch or pull request, and single
      commits apart, and say what each is compared with. This replaces "new
      since the last look", which was hard to understand.
- [x] Compare a branch with the one it goes into, also in a stack and if the
      main branch here is old.
- [x] Commit from beside the changes.
- [x] Say at once what Git or GitHub is doing, on the branch it is about.
- [x] Keep the last answers of GitHub, and ask it several things at once.
- [x] Do not have Git read files again at every look. In a project with Git LFS
      this took 20 seconds each time.
- [ ] Push from beside the changes after committing.
- [x] Comments on lines of code, for the agent.
- [x] Have a step of the agent explained in plain words.
- [x] Review a branch or pull request without checking it out.
- [x] Tell a chat when its worktree has another branch than before.
- [x] Say when an agent out of view stops, fails or asks: as a notification of
      the system, in the status bar and on the map.
- [x] Draw long stacks of branches as columns, with no line through a name.
- [x] Create and merge pull requests. Those above are pointed to the base, and
      commits that were squashed can be left behind.
- [x] Try creating, commenting and merging on a real GitHub repository.

## Vers

A small world in which agents can be watched.

- [x] An empty `.vers` file shows the house, where everybody plays what agents
      will do. The look was decided on with this.
- [x] It is drawn on the graphics card, from models (`.glb`) and shaders
      (`.wgsl`) in `crates/verso-vers`.
- [x] The light is worked out on the graphics card too, so that new sizes and
      moved furniture show at once.
- [ ] GPUI copies each picture into its own texture. Once it can show ours,
      `surface.rs` in `verso-vers` goes.
- [ ] A language server for `.wgsl`.
- [x] Show the chats that are open and the queue, with a click that leads there.
- [x] Settings > Vers, for the world that is outside of all projects.
- [x] Timber and Stardust, the shop, decorating, the wardrobe, and pull requests
      as works of art in an album and a museum.
- [x] A file for each model, and how to make them: `models/README.md` there.
- [ ] Try it on Windows and on a slow graphics card.
- [ ] The other buildings, and grounds on which they stand.
- [ ] Display cases, gestures, and whole outfits in one piece.
- [ ] Filter the album by family, repository and what is shown.
- [ ] Collect pull requests of repositories that are not open.
- [ ] Keepsakes for waiting, commands, files and smaller contexts.
- [ ] Reduced motion.
- [ ] Packing papers shows only for `/compact`, not when an agent does it itself.

## From the review of 27 December 2026

Found by an agent by reading. The serious ones are fixed. These are likely:

- [x] A worktree that the user and an agent open at the same moment can be open
      twice, and both write the same chats (`Workspaces::go`).
- [x] Two Versos that have the same folder open write the same chats.
- [ ] They still replace each other's comments, reviewed marks, purposes and
      breakpoints, as each writes the whole file.
- [ ] Windows: a commit of very many files does not fit on a command line.
- [ ] A held message from an agent also holds the user's messages behind it.
- [ ] An agent is told that a message is read after the current turn, also if
      the other one is idle and its queue waits.
- [x] A chat is not saved while its agent writes without a pause.
- [ ] The time shown is wrong for turns that an agent begins by itself.
- [x] An action on the map is dropped without a word while another one runs.
- [ ] Chats are read on the UI thread when a worktree opens.

Not confirmed:

- [ ] Allowing a command just as the agent ends may block the build queue.
- [ ] A process left behind by the agent may delay the news that it has ended.
- [ ] Windows: stopping the agent may leave its child processes running.
- [ ] Windows: a `claude` installed with npm may not be found.
- [ ] Windows: `taskkill` runs on the UI thread.
- [ ] Windows: ignored build output may cause constant reading during builds.
- [ ] Each save may set up all folder watches again in large repositories.

Not reviewed yet: `verso-model`, `verso-html`, `verso-syntax`, `verso-review`,
most of `verso-run`, the diff code in `verso-git`, and much of the UI.

## Checks still to do

- [x] Build, test and run on Windows.
