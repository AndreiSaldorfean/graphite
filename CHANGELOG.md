# Changelog

All notable changes to graphite are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [0.3.0] - 2026-12-10

### Added
- Actions on a single change in the side-by-side diff, where they're easy to
  find: buttons on the change under the mouse or cursor (Remove from
  Commit… in a commit's diff; Stage / Discard Change for unstaged changes;
  Unstage Change for staged ones), the same in a right-click menu (with Copy
  Old / New Lines), and tooltips on the small buttons between the panes.
- Code moved to or from another file opens in a peek: click the striped
  side of the move (labelled "⇄ moved to file:lines") and the other file
  opens over that pane, scrolled level with the moved block, with a purple
  trail joining the two and the words that changed on the way highlighted.
  It follows the diff as it scrolls and scrolls on its own; Esc, × or a
  click elsewhere closes it.

### Changed
- The diff no longer puts the other file's lines inline next to moved code;
  that side shows the label (and a tooltip on hover) instead.

### Fixed
- A moved function's closing brace showed as deleted instead of moved.

## [0.2.1] - 2026-12-10

### Fixed
- Removing files or changes from a commit froze the window (badly on Windows
  and WSL): the dialog walked the history on every frame. It now reads what
  it shows once, and replaying the later commits is about 15 times faster.
- Amending staged changes into a commit froze or seemed to crash: it ran a
  fixup commit and a rebase through git on the UI thread, waiting on hooks,
  a signing passphrase or locked files. It now rewrites the commit in memory
  (about 40 times faster) and leaves the working tree alone. Amend and
  remove-from-commit don't run commit hooks or sign the rewritten commits.
- Code moved to another file sometimes didn't show next to where it came
  from: a function moved inside a module that moved as a whole cut the move
  into pieces and lost lines, and a method that went to another file than
  its enclosing block showed as moved to the wrong file.

## [0.2.0] - 2026-12-10

### Added
- Merge editor for conflicted files, like VS Code's: Incoming and Current
  side by side with their changes against the base, the Result (the working
  file, editable with Vim keys) below. Accept Current, Incoming, Both or Base
  per conflict (or for all), take a whole side's file, reset to git's merge,
  then Mark as Resolved. Conflicts git joined together stay linked to both
  sides' changes.
- Merges, rebases, cherry-picks and reverts that stop on conflicts: a banner
  in Source Control with Commit Merge / Continue and Abort, a MERGE CHANGES
  section, and the state in the graph and status bar.
- Merge a branch into the current one from the graph's menu.
- Remove files (right-click in the Commit pane, several at once too) or
  single changes (the − button in a commit's diff) from a commit: keep them
  as local changes, or delete them permanently. Later commits are replayed on
  top in memory; if one depends on the change, nothing changes.
- Compare two branches, tags or commits (Graph → Compare…, "Select for
  Compare" / "Compare with Selected", "Compare with <branch>"): since they
  diverged (merge base, like GitHub) or tree against tree, with ahead / behind
  counts, in the Commit pane. It shows the commits (git log both ways: on the
  compare side only, and on the base side only), each opening up to its own
  files, and the changed files (git diff).

## [0.1.0] - 2026-12-10

The first release.

### Graph
- Commit graph of all branches, with branch, remote and tag badges.
- Branch picker: show the history of one branch, tag or commit (any revision
  git understands, like `HEAD~3`), or all branches.
- Right-click a commit: show its history, copy its hash, or amend the staged
  changes into it.

### Local changes
- Staged and unstaged files in separate, colour-coded sections (green staged,
  amber unstaged), also in the diff header, graph and status bar.
- Stage and unstage whole files, a selection of files, or single changes
  (`dp` / `do` in the diff view).
- Select several files with Ctrl+click, Shift+click, Shift+arrows or Ctrl+A.
- Discard changes in one or more files, after a confirmation: unstaged files
  go back to their staged version, untracked files are deleted, staged files
  go back to HEAD.
- Amend the staged changes into any commit (Shift+A on the graph), like
  lazygit: a fixup commit and an autosquash rebase. Unstaged changes are kept,
  and if the rebase would conflict nothing changes.
- A separate Commit pane for the commit or stash picked in the graph, so local
  changes stay visible.

### Diff view
- Side-by-side diffs from tree-diff: moves across and within files, token-level
  highlights, whitespace-only and re-flowed lines marked as such.
- Edit the working-tree side in place; the diff re-aligns as you type.
- Vim keys: motions, counts, operators, text objects, insert, visual and
  visual-line mode, undo / redo, `:w`. Or a plain editing mode with the usual
  keys and the system clipboard.

### Interface
- A VS Code-like look, Dark Modern and Light Modern themes (or follow the
  system).
- Files as a list or as a folder tree, with VS Code's file type icons (Seti).
- Panes can be moved, split, stacked and closed; the layout is remembered and
  closed panes reopen where they belong.
- Settings pane: theme, UI and editor fonts and sizes, Vim on or off, file
  view.
- App icon and desktop entry for Linux launchers.

[0.3.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.3.0
[0.2.1]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.2.1
[0.2.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.2.0
[0.1.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.1.0
