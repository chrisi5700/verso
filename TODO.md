# To do

What to build next, in order. `AGENTIC_IDE_SPEC.md` says how each part should
behave; the stories are given in brackets.

## 1. Actions (US15)

Everything below hangs off this, so it comes first.

- [ ] One list of every action, with its name, group, shortcut and whether it
      is available now. Buttons, menus, search and settings all read from it.
- [ ] Ctrl+Shift+P: search all actions and run one.
- [ ] Ctrl+P: open a file by typing part of its name, in the same popup.
- [ ] Menu bar: File, Edit, Selection, View, Go, Run.
- [ ] Hints over buttons that name the action and its current shortcut.

## 2. Window

- [ ] Sidebar of icons for files, search and Git changes.
- [ ] File icons in the lists, trees and tabs.
- [ ] Take "Compare with" out of the toolbar.
- [ ] Horizontal scroll bar for long lines.
- [ ] Vertical scroll bars.

## 3. Settings (US15)

- [ ] A settings file and a page to edit it, applied without a restart.
- [ ] Font family and size, for code and for the interface.
- [ ] Themes. All colours already live in `crates/verso/src/theme.rs`.
- [ ] Where old code appears: below, in place or unfolded. Replaces the
      buttons above the code.
- [ ] Shortcuts, with a warning when two actions share one.
- [ ] Language servers, currently fixed in `crates/verso-lang/servers.toml`.

## 4. Editing (US14)

- [ ] Select text with the mouse and keyboard, and copy it.
- [ ] Context menu for code, files and tabs.
- [ ] Text buffer with typing, cut, paste, undo and redo.
- [ ] Save, and mark files that have unsaved edits.
- [ ] Handle a file that changes on disk while it has unsaved edits.
- [ ] Update highlighting and change marks while typing.
- [ ] Find and replace in the file.
- [ ] Several files open in tabs.

## 5. Reading and review

- [ ] Go to definition, references and callers, and back (US05, US13).
- [ ] Search symbols and text (US05).
- [ ] Mark reviewed, with marks that survive line shifts (section 4).
- [ ] Watch for file changes instead of asking Git every two seconds.
- [ ] Connect an agent (US06).

## Checks still to do

- [ ] Build, test and run on Windows. So far only the types are checked.
