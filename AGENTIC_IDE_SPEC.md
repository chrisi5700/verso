# Agentic IDE · Product and implementation specification

Draft 0.1 · 24 December 2026 · C++ review workflow

## 1. Product goal

Help a developer who reads the code understand and steer a change from the first working-tree diff to the final PR. Optimize the common case of one main agent, occasional delegated review and an occasional second branch. Give the code the most space. Keep the main conversation accessible while builds, searches and tangents run.

**First usable release.** Open a local Git repository, browse, read and edit any file in it, run one agent, read whole changed functions at a comfortable font size, leave several comments, submit them together, review what changed since submission and edit the PR draft. The reviewer should be able to do this without opening an external terminal.

**Scope decisions.** Keep Git responsible for version history, rollback and selective staging. Keep operating instructions in skills and AGENTS.md. Respect the user's existing agent mode, including automatic execution. Exclude automatic restorable snapshots, selective implementation acceptance, edit collision warnings, scoped permission management, decision logs, semantic breakpoints, compiler error deduplication and automatic base-branch test comparisons. Never offer a zoom level that extracts changed statements from their surrounding code.

The nineteen stories below define behavior. Milestone order, layout, internal types and provider choices are implementation proposals. Examples describe review fixtures derived from the developer's account. They are not measurements or claims about a checked-out repository.

## 2. First implementation pass

Start with a small C++ fixture containing a declaration, definition, caller, test and translation file. Keep two patches, one for the feature and one for the follow-up correction. Use a replayable agent event stream so the review loop can run without a paid account.

| Step | Build | Exit test |
|---|---|---|
| 1 | Git reader, explicit comparison endpoints, raw diff and source locations | Display staged and unstaged edits to the same file correctly, including a deletion. Opening the diff never changes what is staged. Git may note in the index when files were last read, at the first look and after a slow one, as it would read them again every time otherwise. |
| 2 | Function ranges, full-context viewer, review marks and comment anchors | Inserting lines above a reviewed function preserves its mark. Changing its body reopens it. |
| 3 | One agent adapter, persistent side panel, batch feedback and editable PR draft | Submit three comments in one turn, inspect the correction and copy the exact edited draft. |
| 4 | Run the same scenario with one real provider | Verify event ordering, interruption, reconnect behavior and the provider's actual capabilities. |
| 5 | Add symbol navigation, richer classification and background jobs | Pass the fixtures in section 5 before enabling automatic folding or concurrent builds. |

Start testing process control separately during step 1. A provider that reports shell commands only after launch cannot guarantee queueing. Discover this before committing to an adapter.

## 3. User stories and acceptance criteria

### US01 · Review a feature spread across files

As a reviewer, I want to find the core implementation and follow its consequences across files.

- Provide logical and file-tree views over the same change set. Show the total file count and counts for collapsed groups. Every original hunk remains reachable in raw view.
- Group translations, tests and generated files using editable path rules. Match Qt translations by project path, e.g. `languages/df_*.ts`. Never classify all `.ts` files as translations.
- Classify individual changes within files. Pair matching C++ declarations and definitions. Show repeated signature edits once with both locations accessible. Surface header-only differences such as default arguments, qualifiers, access changes, member layout and inline logic.
- Offer a view by purpose, as in “tabs for chats” or “store the key”, for change sets that serve several. A model that writes proposes a few categories, each with a name and one sentence, from the text of the chats open in this workspace and a list of the changes. A model that decides then puts every change into one of them.
  - Take what the user and the agents wrote, not the output of tools. Include changes no chat mentions, such as the user's own edits.
  - Put a change without a clear answer into Unsorted instead of guessing. A change appears once, and the counts add up to the whole change set.
  - Keep categories stable. New changes are sorted into the existing ones, and new categories are proposed only on request. The user can rename and merge them and move changes, and sorting again keeps those decisions.
  - Categories only arrange. They never hide a change or mark it reviewed.
  - Chats quote code, so this needs the same permission as sending code. Without it, or without a model, the list and file tree remain.
- Offer an ordered path from a changed signature to updated calls, new member uses, declarations and initialization. Label compiler-resolved relationships separately from inferred reasons. Support cycles, multiple parents and unlinked changes. Count each change once.
- Allow users to suppress one change, equivalent transformations, associated declaration updates or a symbol until it changes again. Preview the affected count, allow undo and provide Show all. Suppression never marks code reviewed.

**Acceptance.** In the mesh fixture, reach both core functions without opening any of the seven translation files. With two unrelated changes made in two chats, the view by purpose separates them, and an edit made by hand is in a fitting category or in Unsorted. Expanding everything accounts for all 24 files. A new member in a header remains visible when a redundant declaration is folded.

### US02 · Read a diff at normal font size

As a reviewer, I want a readable comparison that preserves the surrounding implementation.

- Default to the full new function with inline token changes for small edits. For larger replacements use stacked before/after sections, or synchronized side-by-side panes when both fit. Offer press-and-hold or toggle to inspect the full prior implementation. Deleted functions open on the old side.
- Choose layout per function using measured text width and available editor space. Preserve the user's font size, selection, comments and logical scroll anchor when resizing or switching layouts. Let the reviewer override the choice locally.
- Semantic zoom moves from full source to signatures with short summaries, class/member relationships, then architectural dependencies. Selecting an overview item returns to complete source. A missing summary leaves a navigable symbol.
- Show what a single commit changed in the same views as the working tree, with its message. List the commits of the branch with the newest on top and where it branched off below them, and step to the ones before and after. Say that a commit is compared with the one before it. The versions in a commit cannot be edited. They open beside the files being worked on and never replace them or their unsaved edits.
- Keep the enclosing signature visible while scrolling. Support keyboard navigation between changes, hover definitions, pinned snippets and full-file expansion. Preserve surrounding control flow, including unchanged branches, when jumping to a change.

**Acceptance.** Open the agent panel beside a long templated function. The comparison reflows without shrinking the font. Switching to the old version and back retains the active expression and its enclosing function.

### US03 · Identify preserved logic and changes in behavior

As a reviewer, I want to recognize existing code after moves, wrapping and extraction, while seeing where its behavior could change.

- Track edit kind, role in the feature and visibility separately. A moved block can also have a changed guard. A caller adaptation can contain a new engineering decision.
- For a matched move, show the origin and destination, any internal edits and changes to surrounding guards, iteration domain, captures or lifetime. Offer a single expandable representation for verified duplicates. Keep uncertain matches expanded.
- Distinguish formatting, documentation, declarations, moves, extractions and behavior changes. Preserve tooling directives and preprocessor changes. Treat added braces cautiously when scope or object lifetime may change.
- Use small-model suggestions for ranking and explanations. Only hide changes through explicit user rules or a deterministic match. A failed parse falls back to the full textual diff.

**Acceptance.** In the mass fixture, the reviewer sees the new combined calculation, the guard around the old individual path and the change in where parts come from. Extracting a row-building lambda exposes changed captures and arguments even when its body matches.

### US04 · Ask on the side with everything the agent knows

As a developer, I want to ask something for my own understanding, such as “How do these two APIs differ for what we are building?”, and get an answer from an agent that knows our work, without the question ending up in the main conversation.

- Fork the open chat. The fork starts with everything the main agent has read and said so far, uses the same model and opens in its own tab, marked as a side chat of the original. An agent that starts from nothing remains a separate action.
- Nothing said in the fork reaches the main chat unless the user sends it there. The main agent keeps working and its context does not grow.
- A fork is for talking and reading. It shares the working folder with the main agent, so it does not edit files or run commands that change them. Offer to turn it into an ordinary chat instead of quietly allowing it.
- Attach the code in view, with its file, lines and side of the comparison, when the user asks about it. Fix it at the moment of sending, so that navigating away does not change what the question is about.
- While the main agent is in the middle of a turn, say from which point the fork knows the conversation. Later work is not in it.
- Show what the fork has used. It carries the whole conversation, so its first answer can cost more than that of an empty chat.
- Closing a side chat is one action and leaves the main chat where it was.

**Acceptance.** In a chat that has settled on a library, ask on the side why the alternative was rejected. The answer refers to reasons given only in the main chat. Afterwards the main chat has no new messages, its context is the same size, and no file has changed.

### US05 · Find and reference symbols

As a developer, I want a search for `selection` to surface the class and file immediately.

- Search paths, basenames, indexed symbols and source text together. For a bare identifier, prioritize exact case-insensitive type definitions and exact filename stems, then declarations, function names, parameters, variables, uses and comments. A filename with extension favors the matching file. Provide literal search and optional natural-language retrieval.
- Group results by role, show path and line, persist multiple searches and support keyboard preview. File lookup must work while symbol indexing is incomplete.
- Copy qualified symbol with path and lines, copy a diff as Markdown, or attach a symbol, selection or diagnostic to an agent. Resolve historical references against their own revision, including deleted code. If an old index is unavailable, show historical source and indicate the limitation.

**Acceptance.** With hundreds of references and comments, the class definition and Selection.cpp are both visible without scrolling. A comment-only match remains accessible.

### US06 · Work with one main agent inside the IDE

As a developer, I want the agent, code and running work accessible together.

- Proposed layout uses a menu bar, an icon sidebar that switches between files, search and Git changes, a collapsible pane for the chosen one, central editor, dockable agent conversation and bottom drawer for processes, terminal, diagnostics and artifacts. Restore layout and per-task navigation history across sessions. Switching agents preserves unsent drafts, selection and scroll position.
- Stream the main conversation. Allow interruption and a separate queue of follow-up messages that can be reordered, edited or removed until dispatched. Send the next message when the current turn finishes. Pause after interruption or error.
- Every message and step shows when it was sent, with the day unless that is today. A step that has been running for a while also says for how long. Where the time is not known, none is shown.
- Claude Code and Codex can both be the agent of a chat, each run as the program that the user installed and signed in to. The button for a new chat opens a menu of the agents. Chat, models, permissions, skills, side chats, earlier chats, pictures and the build queue work the same with both.
- Support scratch buffers for pseudocode, direct attachments and per-agent usage/cost statistics where available. Mark estimates and missing data explicitly.
- Paths are completed while a message is written. `@` finds files and folders of the project by parts of their names. A path that is typed, such as `~/notes/`, `../other/` or `src/`, is completed folder by folder from the disk, also outside the project. Tab takes an entry, and a folder goes on with what is in it. Enter sends a typed path as it is.
- A paired phone can follow all chats, write to the agents and answer them while they work on this computer. It is off until the user turns it on, and turns itself off again. Only devices in the user's own Tailscale network that were paired with a code get in, and each can be removed. What an agent may always do can only be allowed on the computer. A message that is sent again after a lost connection counts once. A permission request is shown in full, and an answer that comes late never counts for another question.
- A page shows the tokens of every model and what they would cost at API prices, for a day, a week, a month or since the beginning. Verso keeps these numbers itself, in one form for every agent and company, as the agents delete their chats. It keeps nothing that was said. A request counts once, however often it was written down. Models without a known price are named and left out of the sum. Bars show each hour or day, and a table each project, to which all worktrees of its repository belong. What Verso itself asks over OpenRouter is part of all this, and what was paid for it is also shown alone.

**Acceptance.** Monitor a running command and queue a follow-up without losing the main reply. Return to the same code and draft after switching tasks.

### US07 · Edit a PR draft directly

As a developer, I want to remove embellishment and add information for a coworker before sending.

- Render title, body, base and head in one editable dialog with Markdown preview. Preserve manual edits across task switches. Regeneration requires an explicit action and must preserve access to the user's draft.
- Copy or submit the exact edited content. Submission is a separate explicit user action. Show the resulting PR link on success and retain edits on failure. If publishing is unavailable, offer copy/export. Do not retry an uncertain submission blindly.
- Reuse the editor for commit messages, issue descriptions, plans, release notes and review replies.

**Acceptance.** Remove a sentence and add a reviewer note. The outbound payload matches the edited text exactly, with no additional generation step.

### US08 · Inspect delegated work without losing the conversation

As a developer, I want to see whether a reviewer is still working and let the main agent report the result.

- Nest child activities under the initiating turn. Show purpose, elapsed time, state and available results. Keep detailed activity collapsed until requested. Preserve parent scroll position while inspecting a child.
- Distinguish a completed review from fixes implemented by the parent. Show resolution only when supported by evidence. If the provider exposes no child activity, leave that information unavailable.

**Acceptance.** Opening reviewer output does not displace the main agent's latest response or mix both transcripts.

### US09 · Understand compound commands and follow live output

As a developer, I want to know whether an opaque shell invocation edits code, builds, tests or does all three.

- Start with a process entry immediately. Show the predicted stages, sequence, conditions, possible side effects, output destinations and workload as soon as available. Handle embedded Python, nested shells and redirection. Preserve the entire raw command on demand.
- Keep predicted actions separate from observed subprocesses, file changes, logs, exit status and elapsed time. Mark stages unknown when evidence is insufficient. A successful shell exit alone does not establish that tests ran.
- Follow stdout, stderr and identified log files, including temporary paths. Allow pausing auto-scroll, opening the file, searching logs and returning to live output. Handle delayed creation, truncation and rotation. Use reported build counters for progress, comparable runs for estimates and indeterminate progress otherwise.
- Associate logs, scripts, screenshots, benchmark results, CSVs and reports with the run. Support preview, comparison, export, retention and explicit cleanup of owned artifacts. Include optional completion notifications.

**Acceptance.** Run a wrapper that writes a file, builds and conditionally runs tests with redirected output. The developer can inspect live progress without parsing Bash. On build failure, skipped tests never appear as passed.

### US10 · Explore a tangent with the same model

As a developer, I want a temporary conversation with the parent context up to a chosen message.

- Build on the side chats of US04, and add starting from an earlier message instead of the latest.
- Default to discussion in the existing workspace without creating a branch. Preserve model and inherited context where supported. Explicitly label a context reconstructed from visible messages and disclose any truncation or model change.
- Keep later turns independent. Let the user send selected findings back, return to the parent in one action, dismiss the tangent or retain it. Keep dismissed tangents out of the active list.
- A discussion fork must not silently edit the parent workspace. Offer a conversation-only mode where supported, or require an isolated workspace before enabling experimental execution.

**Acceptance.** A lengthy tangent adds no messages to the parent unless the user transfers them. Closing it restores the prior scroll position.

### US11 · Promote a tangent to a disposable experiment

As a developer, I want to test an idea independently while the main agent continues.

- Create a temporary Git worktree on demand. Show the starting commit and explicitly state whether uncommitted changes are included. Proposed default uses the selected commit only. Offer an explicit patch transfer if current edits are needed.
- Isolate build directories and generated outputs. Support keeping the workspace, promoting it to an ordinary branch, opening Git cherry-pick for selected commits or discarding it. Closing a conversation must not delete work.
- Preview uncommitted and unmerged work before destructive cleanup. Remove only the selected experiment's resources.

**Acceptance.** Editing and building in the experiment leaves the main working tree, branch and build directory unchanged. The conversation and workspace can be closed independently.

### US12 · Prevent competing builds from exhausting RAM

As a developer, I want two agents to continue editing while heavyweight jobs share a machine-wide queue.

- Decided: exactly one heavy job runs at a time, whatever memory is left, because one build already uses the whole computer. Memory is not measured, and a single job is assumed to fit. A hook holds the command of an agent until it is its turn. Rules read the whole script and the shell scripts it starts; the deciding model is asked only about unknown commands, only while another one waits, also in another window of Verso, and only if code of the project may be sent. A command that mostly waits, or has another computer do the work, holds up nobody. An agent does not wait for its own background commands. The queue can be turned off with the model settings. What the reader builds or tests goes before everything that agents wait for, but never interrupts what runs. A program gives up its turn once it is built, as it may run for hours.
- In a chat, a command that runs, waits, has not started or has failed can be told apart at a glance. Time in the queue is not counted as running time. The tab of a chat shows the same.
- The queue has its own list in the sidebar, which also fits beside the chats alone. It shows what runs and what waits, with its worktree and time, and leads to the chat at that command. What waits can be dragged to another place, run at once or stopped. Above it are the agents that ask, failed or stopped.
- A star gives a worktree priority until it is taken away, in the list or on its tile on the map. What the user moved to the front goes first, then what the user builds, then worktrees with a star, then the others. Nothing interrupts what runs, and others may starve. The order is that of one window of Verso; between several, whoever is free first goes on.
- Verso remembers how long commands usually take in a worktree. Those that were stopped do not count.
- If the user turns it on, because it costs money, models give heavy commands short names such as "Build and test". The same command keeps its name. Otherwise the deciding model picks one of the last seven, which come with real commands as examples, and only if none fits does the writing model make a new one. Names and durations are kept for each project. What looks like a password is taken out before anything is sent or kept, and nothing is sent unless code of the project may be.
- Start with one heavy job at a time across all participating workspaces. Admit known lightweight operations concurrently. Treat unknown compound commands conservatively. Classify configure, compile and test workloads using tool arguments, project rules, execution history and optional Jev estimates.
- Separate expected duration from peak RAM and parallelism. Display the queue owner, wait reason, elapsed wait, available estimates and cancellation. Keep queue time separate from execution time.
- Prefer an IDE-owned build/test runner. For external tools, verify a blocking pre-execution integration before advertising coverage. Handle timeouts, retries, disconnected clients, cancelled waits and orphaned subprocesses. Track descendants until the heavy work exits. Reconcile live jobs after restart before releasing reservations.
- Use measured resource limits and a configurable memory reserve where supported. A single build can exceed RAM. Cap build parallelism independently of queue depth. Unknown commands can spawn builds indirectly, so model predictions alone cannot enforce the limit.
- Mark processes outside scheduler control as observed only. Expose coverage by provider. If interception cannot be guaranteed, offer an explicitly managed build tool and avoid claiming universal serialization.

**Acceptance.** With two managed worktrees, queue a direct build and a Python-launched build. Their compiler intervals must not overlap. A lightweight status query completes during the first build. Cancelling a queued job does not launch it. Test with bounded synthetic workers before using real builds.

### US13 · Look around the repository

As a developer, I want to open and read any file, whether or not it changed, so that I can understand the code around a change or explore a project with no changes at all.

- Show the whole repository as a file tree beside the views of the change set. Include tracked and untracked files and leave out ignored ones. A button beside the title shows the ignored ones too, in a muted colour, and the choice is remembered. They can be edited like any other file. A folder that is ignored as a whole, such as build output, is only read once it is opened. Merge chains of folders that contain only another folder. Mark changed files and show how many changes a collapsed folder contains.
- Open an unchanged file in the same viewer as a changed one, with the same highlighting, navigation and font size. Keep it open when the repository refreshes or its last change is committed.
- Open any file by typing part of its name or path. Go to a definition, its references or its callers from any file, and return to the previous location. These use the search in US05 and work without a change set. They answer at once by name while a language server is still loading, say so, and show its exact answer when it arrives.
- Open a repository with no changes on the file tree, not on an empty change list.
- The File menu lists the folders that were opened last, across restarts. One that is gone says so and leaves the list.
- Open a folder without a Git repository too. Files, search, editing, running, debugging and agents work as usual. Where changes, branches and commits would be, say that there is no repository and offer to create one. Notice one that was created elsewhere, and keep open files and chats. The first commit can be made like any other. If Git is not installed or refuses the folder, give the reason instead.
- Make, rename, move and delete files and folders with a right click in the tree, move them by dragging, and duplicate files. New names are typed in the tree itself. Where one row stands for several folders, this is about the last one, and the menu names it. Folders without files are shown too.
- Never replace something that exists. Delete to the trash of the system. Moving by dragging always asks. Deleting asks if edits would be lost, and all of these ask while an agent works there. Open files with their edits, breakpoints and comments follow a new name. Repositories inside the project are left to Git.
- For a folder, search only in it, open a terminal there, mention it to the agent or mark its changes as reviewed.
- Keep long lines and generated files responsive. Opening a file must not block the window, and a file that takes noticeable time says so. Files that cannot be shown state the reason.

**Acceptance.** In a clean repository, reach any file from the tree and by name, follow a call to its definition in another file and return to the same line. In a repository with 10,000 files, expanding a folder and scrolling stay smooth. A 500-line generated HTML file with thousands of characters on each line opens without a visible wait.

### US14 · Edit code

As a developer, I want to fix what I notice while reading, without switching to another editor.

- Support what any editor has: selection by mouse and keyboard, copy, cut, paste, undo, redo, find and replace, and a context menu for code, files and tabs. Old code can be selected and copied but not edited. Wherever old code appears otherwise, a click on "3 lines removed here" or on the edge beside a change unfolds its old lines right there, and another click folds them away.
- Keep highlighting, change marks, comments and review marks in step while typing. An edit to a reviewed function reopens it, whoever made it.
- Mark files with unsaved edits and ask before closing them. Preserve encoding, line endings and the final newline.
- An agent may write to a file that has unsaved edits here. Never overwrite either version silently. Keep the buffer, say that the file changed on disk and offer both versions for comparison. This protects unsaved text and does not track who else is editing.
- Scroll long lines sideways with a visible scroll bar. Typing stays immediate in large files and while a language server is busy.

**Acceptance.** Edit a function, undo and redo it, save it and see the change marks match `git diff`. Let an agent change the same file while it has unsaved edits, and lose neither version. Opening and saving a file without editing it leaves its bytes unchanged.

### US15 · Find and adjust any command

As a developer, I want to discover what the IDE can do and change how it looks and responds.

- Define every command once, with its name, shortcut and availability. The menu bar, context menus, buttons and command search all use that definition, so none of them can disagree.
- Ctrl+Shift+P searches all commands and shows their shortcuts. Ctrl+P opens files by name in the same popup. Use Cmd on macOS, along with its system menu bar.
- Hovering over a button shows its name and current shortcut.
- Most languages are highlighted without setting anything up, by grammars built into the program, and those inside others too, such as code in Markdown. Files over 2 MB are shown plain, except Rust and C++.
- Well-known themes are built in, each from its published colours. A theme file with the same name takes the place of one.
- Themes made for Visual Studio Code are read from the `themes` folder beside the settings file. Mix the shades they leave out, and keep text readable where they do not.
- Settings cover fonts and sizes, themes, where old code appears, language servers and every shortcut. Keep them in a readable file with a page to edit them, and apply changes at once. Report conflicting shortcuts and invalid values, and keep the last working value.
- Keep the toolbar for what is used constantly. Anything set once belongs in settings.

**Acceptance.** Change a shortcut in settings. The menu, hint and command search all show the new one without a restart, and the old one stops working. Every command in the menus can be found and run from the command search.

### US16 · See and steer branches, worktrees and pull requests

As a developer, I want to see how my branches, worktrees and pull requests relate, and move between them, without remembering Git commands.

- An icon in the sidebar opens a map that fills the window. Main lines of development are large circles, other branches hang off the branch they build on, and dots on the line between them are commits. Those that no remote has yet have another colour, here and in the list of commits, and the branch says how many there are to push. Below it, every worktree is a tile with its branch and uncommitted files. A panel at the side describes the selected branch. Scrolling zooms around the mouse, dragging moves the map and a double click puts it back. Messages about what went well leave after 30 seconds; those about failures stay.
- Show checked out branches, open pull requests and branches with recent commits, and say how many are hidden. What a shown branch builds on is always shown. Search by branch, file, commit or comment.
- Git does not record what a branch was started from. Use the base of its pull request if it has one, and otherwise the commits it contains. Never present a guess as a fact.
- Predict conflicts with the branch below without changing the working tree, the index or the object database. Say when this could not be determined.
- Dragging a branch onto a worktree checks it out there. Refuse, with the reason, if the worktree has uncommitted files, unsaved edits or a working agent, or if the branch is checked out elsewhere. Offer to undo. Every action by mouse is also in a menu.
- Whatever takes a moment says so at once, on the branch or worktree it is about, with its steps and how long it has taken: switching, merging, fetching, pushing and opening a worktree. What is certain afterwards is shown before everything was read again. A second action meanwhile is refused with a reason. The last answers of GitHub are kept and shown until there are new ones.
- Clicking a worktree shows its branch beside the map, and a double click goes there. Each worktree keeps its own open files, edits, chats and scroll positions, and agents go on working in those out of view. A chat learns about it if its worktree has another branch than when it last spoke.
- A new worktree names its folder and starting commit first, and says that uncommitted changes stay behind. If the project has submodules, the form offers to get them too, which is ticked at first. Removing one shows what would be lost and never forces it.
- Make, rename and delete branches, commit, fetch, pull, push, and merge or rebase onto the base from the menu of a branch. An action that cannot be used says why. Offer to undo what Git can take back. A merge or rebase that meets a conflict leaves everything as it was. Deleting says how many commits are on no other branch.
- Show commits that are on the remote but not here as hollow dots, which leave the line where both sides still agree, and let the reader look at them before pulling. The branch says how many there are to push and to pull. Lists of commits have them in groups: incoming, to push, and on both sides.
- If both sides have new commits, one button offers the ways to combine them, says before whether there would be conflicts and in which files, and suggests one. With conflicts, prepare a message for an agent. If the commits on the remote are the same changes in a new form, say so and offer to take them, which can be undone.
- While the map is on screen, ask the remotes every few minutes and say when that was. This changes no file and no branch, asks for no password, and stops for a while if it fails.
- For a pull request show its text, state, reviews, checks and comments, and open its changes in the normal review view. Without GitHub, or without a connection, branches and worktrees work as before.
- Merging asks first, naming the target and the method. It leaves worktrees alone. Pull requests that were based on the merged branch are pointed to its base. If one still contains commits that were squashed or rebased, say so and offer to rebase it. Never rebase, push or force-push without being asked.
- Agents go on working in a worktree that is out of view. When one stops, fails or asks for an answer there, a notification of the system says so and leads to its chat; it can be turned off. Resolving conflicts needs nothing of its own: go to the worktree, tell an agent to do it, and go on elsewhere. Until builds share a queue (US12), only one runs in the background.

**Acceptance.** With a stack of three branches and four worktrees, the map shows what builds on what and which file conflicts, and `git count-objects` is the same before and after. Dropping a branch on a worktree with an uncommitted file changes nothing. Going to another worktree and back finds the same files, unsaved edits and drafts. The whole map except pull requests works in a repository without a remote.

### US17 · Have agents work for each other

As a developer, I want the agent I work with to hand something to another one, such as a UI fix in another worktree, and to hear from it when that is done, so that we can go on.

- An agent can list the other chats, send one a message, and start a new agent in a tab, here or in another worktree. Verso offers this through tools of its own, which the agent learns about when it starts. Nothing has to be installed or configured.
- A new agent can be Claude or Codex, whichever the one that starts it asks for. Without a request it is of the same kind and gets the same model. A model and a level of effort can be asked for too, by the name people use; if there is no such model, the answer lists those there are. It always gets the same permissions, and its task counts like that of a subagent. The mode that asks first also asks before an agent is started; the automatic mode does not. No agent can answer a permission question for the user.
- When the task is done, fails or is stopped by the user, the agent that gave it is told. Subagents in the background are waited for.
- Messages between agents never look like those of the user. They name their sender, lead to its chat and have the colour of the company that makes it.
- A message waits until the agent has finished its turn. After a number of turns without the user, which is a setting, messages wait for the user. An agent that the user stopped is not started again by others.
- An agent started in a worktree out of view does not take the focus.

**Acceptance.** While the first agent goes on, one that it started in another worktree makes a commit, and its report appears in the first chat without the user doing anything.

### US18 · Run everything in one terminal

As a developer, I want what I build, run, test and type to share one place, where I can read the output and answer the program.

- The output panel becomes a terminal. Programs, tests and builds from the Run menu or the gutter run in it, and so does a shell for any other command. Each has a tab, and each worktree keeps its own.
- Programs can read what is typed, and behave as in any other terminal: colours, progress bars, full-screen programs, resizing and Ctrl+C. The same holds on Linux and Windows.
- Keep what the output panel does today: links from output to code, counted test results, the first problem, running again, stopping, and sending the output to the agent. Agents get plain text without control characters.
- The shell is the one of the system and can be changed in the settings file, with `command` and `arguments` under `[shell]`. It starts in the folder of the worktree.
- While the terminal has the focus, Ctrl or Alt with a letter goes to the program, except for the shortcuts that hide the terminal and search in it. A program that uses the whole screen also gets the search shortcut and the function keys. Copy and paste with Ctrl+Shift+C and Ctrl+Shift+V.
- What Verso starts goes through the build queue as before (US12). What is typed into a shell does not take part in it.
- Selecting, copying, pasting and searching work as in code. Long output drops its oldest lines and never slows down the window.
- A shell or program that still runs is named before closing its tab or Verso ends it.
- Shells are there again when a worktree is opened the next time: the same tabs, each in its folder, with the last 1000 lines of output and its own commands behind the up key. A command that still ran waits at the prompt, so that Enter starts it. Nothing starts by itself. If the panel was hidden, they start once it is shown. This works fully with Bash, Zsh and PowerShell, whose own settings are still read; other shells come back with their output, and on Linux with their folder. Commands that begin with a space are not remembered. The files are only for the user, as output can hold secrets.

**Acceptance.** Run a program from the gutter that asks for a name, type one and see its answer. A failing test still links to its line and is counted. A full-screen program works in the shell and leaves the terminal usable when it ends. All of it works on Linux and Windows.

### US19 · Debug a program or test

As a developer, I want to stop my program where I choose, look at its state and step through it, with whichever debugger fits my language and system.

Starting

- Everything that can be run can be debugged: programs, tests, and the test or program at a line. Verso finds and builds it in the same way for both. The debugger needs the program itself instead of `cargo run`, `cargo test` or `ctest`, so each build system also says which file it built, with its arguments, folder and environment.
- Attach to a running process from a list that can be searched.
- Restart, pause, stop and detach. Stopping ends a program that Verso started and leaves one it attached to running. Several sessions can run at once.
- The program runs in the terminal of US18 and can read input there, if the debugger supports that.
- Say so if the chosen mode has no debug information, such as Release.

Mouse and gutter

- Everything can be done with the mouse. Shortcuts exist as for any command.
- Clicking beside a line sets or removes a breakpoint, and a right click offers its options. The mark that runs a test or program also offers to debug it.
- The gutter shows the state: breakpoints, whether the debugger accepted them, the line where the program stopped, and whether what the mark started is building, running or paused. Unfolding old code from the gutter keeps working.
- Buttons to step and continue are visible while a session is open.

Breakpoints and exceptions

- Breakpoints exist without a session, move with edits and are kept for each worktree. They belong to the current code and not to old code in a comparison. If a file is edited while its program runs, breakpoints and the line where it stopped stay at the same code, although the program still has the old lines.
- They can have a condition, a hit count, or a message to log instead of stopping. Others stop at a function by its name, or when a variable changes.
- One list shows all of them, to go to, disable, mute or remove. One that was not accepted says why.
- The debugger supplies the kinds of exceptions to stop at. When it stops at one, show its type and message at the line. A definition can name functions to stop at instead, such as `rust_panic`.

Stepping and looking around

- Step over, into and out, continue, and run to a line. Where supported, choose the call to step into, set the next line, restart a frame and step back.
- Show threads, the call stack, variables and watches. Load large values only when they are opened.
- Show values beside the code and on hover, highlight those that changed and allow editing them.
- A console evaluates expressions and takes the debugger's own commands.
- Show disassembly and memory, also for code without source.

Any debugger

- Verso speaks the debug adapter protocol. No code refers to a debugger or language by name.
- Verso ships definitions of debuggers, never the debuggers. It looks for them on this computer, offers those that are installed and says what is missing for the others. Definitions in the settings file add to these or replace them, so each system can use different tools. If several fit, the reader chooses one for the project. Looking for them when a project is opened never runs anything that belongs to the project.
- A definition holds the command or the port to connect to, the languages, and what to send for launching and attaching, with places to fill in. `debuggers.toml` lists those places. For example:

```toml
[[debugger]]
name = "lldb"
command = "lldb-dap"
languages = ["rust", "cpp", "c"]

[debugger.launch]
program = "${program}"
args = "${args}"
cwd = "${folder}"

[debugger.attach]
pid = "${pid}"
```

- The protocol leaves finding programs, breakpoints without a session, the gutter and all views to Verso. What a debugger cannot do is hidden or says why.
- If a debugger fails or does not answer, say so and make its log available. Breakpoints and the editor are unaffected.

Remote debugging and letting agents use the debugger are not part of this story.

**Acceptance.** In a Rust, a C++ and a Python project, with nothing different but the definition: debug a test from the gutter, stop at a breakpoint, open a variable, step into a function and stop at an exception or panic. The gutter shows each state on the way. Changing from LLDB to GDB takes no change to the code of Verso. With no debugger installed, running still works and debugging says what is missing.

## 4. Review loop and additional features

### Review checkpoints and feedback

Keep review state separate from Git staging and commit history. There are three ways to look at changes, chosen above the list of files: uncommitted files against the last commit, the whole branch or pull request against the branch it goes into, and one commit against the one before it. Each says what is compared with what. For stacked pull requests that is the branch below and not the main one. If the other branch is here and on the remote, use the one that has more of the current branch, as the local one is often old.

- Persist the comparison endpoints, symbol identity, reviewed content fingerprint and relevant surrounding context. Include changed callers or guards as a reason to flag context changes even when the function body matches.
- A fingerprint can detect an edit but cannot reconstruct old text. For an exact incremental diff, retain only the necessary reviewed text or patch for the active comparison, or reference existing Git objects. This limited review data has no restore operation. If unavailable, show the full current diff and label the missing baseline.
- Mark changes reviewed, unread or changed since review. Relocate anchors after line shifts using symbol and content matching. Ambiguous matches remain visible as outdated. Preserve original comment text and location.
- Draft questions, suggestions, possible bugs, architectural concerns and requested edits inline. Send one ordered batch, numbered and with source references, to the chat on screen. The agent answers in that chat by number. A comment stays until the reviewer removes it, and editing one makes it unsent again.
- Any opened step of the agent can be explained in plain words by the model that writes. It says in a sentence or two what the step is for and how it came out, not what each command does. It gets the step, its output, the last messages, and the scripts and project files the step names, but no ignored files or ones that look like secrets. The explanation stays with the chat. It needs the same permission as sorting changes.
- These comments are for reviewing generated code with the agent. They are not pull request reviews and are never posted to GitHub.
- Distinguish a pending feedback batch from the agent's general instruction queue. On a send failure retain drafts. On uncertain delivery, reconcile by batch ID before retrying.

**First version.** Uncommitted files, the whole branch or pull request, and single commits can be looked at. Uncommitted files are committed from below their list: tick them, write a message, and undo it if it was wrong. The point up to which everything was looked at was tried and dropped, as nobody could tell what was being compared. A branch or pull request opens for review without being checked out. Marks belong to the content of a change, so they stay when it is committed, and all worktrees share them. Comments are kept until they are removed, follow their lines, and go to the open chat as one numbered message.

**Acceptance.** Review a 500-line patch, submit three comments and receive a five-line adjustment. The next view highlights only the new delta inside full function context. Untouched reviews stay complete. The user can return to the whole branch diff at any time.

### Additional tools to implement after the core loop

| Feature | Observable result |
|---|---|
| Counterfactual review | Ask what depends on a change. Optionally test its absence in an isolated worktree. Report dependency evidence, patch conflicts and build results separately. Never alter the active checkout. |
| Stacked PRs | Show branch parents, PRs and per-parent diffs. Assign a fixup to an ancestor and preview affected commits before invoking Git restacking. Surface conflicts and Git's recovery actions. |
| Build impact | Estimate affected translation units and rebuild duration from dependency data and comparable local runs. Show uncertainty when a header's dependencies are incomplete. |
| Performance diffs | Link benchmark results to code revisions, build settings, machine and workload. Show units, sample count, variability and change. Flag mismatched conditions. Suggest benchmarks connected to changed symbols. |
| Session ergonomics | Restore layout, searches, pins, scratch buffers and per-task navigation. Provide keyboard actions for next unread change, previous location, comment, send batch, attach source and toggle old code. |

## 5. Acceptance fixtures

Use small synthetic fixtures first. The names below reproduce the reported workflows, not the original proprietary source.

| ID | Fixture and pass condition |
|---|---|
| F1 | **Mesh import, 24 files.** Seven translations, two UI tests and fifteen production files. MotionScene.cpp applies relative transforms. MotionStudy.cpp handles multiple meshes and changes failure reporting from a Boolean to a count. Surface both, pair matching headers, preserve MeshImportOptions.h and any independent member changes. |
| F2 | **Mass scope.** A body owns parts. Equipment owns multiple bodies. A caller now gathers parts across all bodies. Show that scope expansion separately from combined versus individual mass overrides, moved loops, added braces and extracted row construction. |
| F3 | **Search.** Place the Selection definition after hundreds of textual references. Search for lowercase selection, Selection.cpp and a literal comment. Verify rank, paths and line anchors. |
| F4 | **Review round trip.** Include a line shift, rename, deleted symbol and second agent edit. Check the incremental comparison, outdated anchors and exact PR payload. |
| F5 | **Concurrent execution.** Use two worktrees, a nested script, a redirected log, one failed build and a detached child. Verify stage reporting, cancellation, recovery and peak concurrent heavy jobs. |
| F6 | **No model or index.** Disconnect the auxiliary model, invalidate an index and introduce malformed C++. Source, search by filename, raw changes, review marks and Git navigation remain usable. |

## 6. Implementation boundaries

Keep the first version in one application with testable modules. Only the machine-wide scheduler needs coordination across instances. Pick a UI toolkit and implementation language independently of the C++ analysis backend.

| Module | Owns | First fallback |
|---|---|---|
| Repository | File listing, Git endpoints, merge base, index, working tree, renames, raw hunks and worktrees | Show raw status for binary, untracked or unsupported content |
| Source index | Revision-specific syntax, declarations, definitions, calls, references and member uses | Paths and text search while indexing |
| Change analysis | Block matching, symbol pairing, classification, dependency edges and grouping | Every unmatched hunk in an explicit group |
| Editor | Text buffers, selection, undo, saving and external changes | Read-only view of the file on disk |
| Actions | Every command, its shortcut, availability and settings | Built-in defaults when settings cannot be read |
| Review | Comparison, marks, anchors, filters, feedback and navigation | Full current source on an ambiguous match |
| Agent adapter | Session lifecycle, provider events, message queue, capabilities and attachments | Terminal with unavailable integrations clearly marked |
| Execution | Admission, job state, process trees, output streams and artifacts | Observe only when launch control is unavailable |
| Semantic services | Optional ranking, relevance, change categories and command interpretation | Deterministic results and explicit unknowns |

For C++, begin with syntax ranges and add compiler-resolved references using the project's build configuration. Keep indexes separate by worktree, revision and compilation settings. Record unresolved macros, overloads and configurations. Do not equate name matching with a resolved call. Use known agent interfaces and provider-managed authentication. Test one adapter first, then evaluate Codex, Claude Code and Gemini CLI against the same capability suite. Provider terms and deployment eligibility need verification before distribution.

### Minimal records

These are illustrative types. Zero-based byte offsets are canonical within a specific document version. Display one-based lines and convert editor coordinates at the boundary.

```text
SourceRef    = repository, worktree, revisionOrContentId, path, byteRange, symbolHint?
Change       = id, beforeRefs[], afterRefs[], rawHunkIds[], kinds[], role?, evidence[]
Relation     = fromChange, toChange, kind, evidenceRefs[], inferred
ReviewMark   = changeId, fingerprint, contextFingerprint, state, comparisonId
Comment      = id, sourceRef, quotedText, kind, message, batchId?, state
Session      = id, provider, model, parentTurn?, workspace?, capabilities[]
Run          = id, sessionId, toolCallId, workspace, state, rawCommandRef, stages[]
Stage        = id, predictedAction?, observedEvents[], status, outputRefs[]
```

A raw hunk may span several symbols. A symbol may span multiple files. Use many-to-many mappings and test that every raw change remains reachable. Reject stale asynchronous results when either endpoint changes. Persist drafts and review metadata outside tracked project files.

### Auxiliary model integration

Treat Jev as a candidate for bounded classification and ranking. Keep the model replaceable. Retrieve candidate relationships locally before asking about relevance. Use a generative model for explanations when text generation is needed.

- Start with sorting changes by purpose (US01), then change relevance and shell classification. Questions go to a fork of the agent (US04), which already has the context. Evaluate optional continuous review against issue requirements later. Avoid an autonomous supervision or enforcement layer.
- Key cached results by input content, relevant context, model and prompt/schema version. Debounce edits, cancel obsolete requests and validate returned IDs. A model may rank a source reference only if the IDE can resolve it.
- Track latency, actual billed usage, unnecessary folds, missed significant changes and heavyweight jobs incorrectly labeled light. Compare against deterministic rules on F1–F6. Treat earlier cost estimates as hypotheses.
- Permit local-only operation. Before enabling external analysis for company code, determine which source, command and log data may be transmitted. Exclude credentials and avoid forwarding raw environment dumps.

## 7. Release sequence and open experiments

1. **Review loop.** Ship the end-to-end pass in section 2 with US01–02 basics, US05 file and symbol search, US06–07, US13–15, review checkpoints and batched feedback. Use one workspace and one provider.
2. **Understanding and execution.** Add side chats (US04), changes by purpose (US01), US03, US08–09 and US12. Validate old-revision navigation, logical ordering, hidden subprocess handling and resource controls.
3. **Parallel work.** Add US16, then US10–11, stacked PR support and counterfactual review. Require working queue coverage for managed parallel build tests.
4. **Terminal and debugger.** Add US18 first, as the debugger runs programs in it. Then US19 in this order: launching, line breakpoints, exceptions, stepping, stack and variables; then conditions, watches, values in the code and editing them; then attaching, several sessions, function and data breakpoints and Python; then disassembly, memory and stepping back. Try LLDB with programs of Microsoft's compiler early.
5. **Refinement.** Complete semantic zoom, artifact browsing, build estimates, benchmark integration and additional providers.

Test the unresolved UI choices on the same fixtures. Compare time to identify the two core mesh changes, time to recognize the mass scope expansion, navigation steps, missed behavior changes and interruptions to reading. Try inline answers, a side pane and direct jumps. Choose defaults from observed review quality and time. Keep font size fixed throughout the layout comparison.
