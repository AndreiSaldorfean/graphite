# Changelog

## v0.6.0

### Features

- **core:** Add a Repositories pane to switch repositories #2 (08733ec3)
- **core:** Build diffs and moves from git diff --color-moved #5 (1c6b7cbb)
- **core:** Pin git diff to the histogram algorithm #5 (6dfe8aa7)
- **core:** Keep moves that changed on the way in one piece #5 (b7b0aba8)
- **core:** Add the Code movement tab, on the git diff backend #4 (dfcb0676)
- **core:** Bring back the file map and a side-by-side move view #4 (412deebc)
- **core:** Show whole files with a ribbon for each move #4 (2cbbbae4)
- **core:** Add a Squash view to the Branch Review #8 (934edfee)
- **core:** Highlight the moved block's line in the move view header #10 (4afac717)
- **core:** Add a right-click menu to the file map's cards #10 (a31db50a)
- **core:** Show the compared files large and bold in the move view #10 (c9354f3c)
- **core:** Compare two cards of the file map in focus #10 (62469fa0)
- **core:** Filter the moves the Code movement tab shows #10 (c449df72)
- **core:** Line up a clicked move's two rows in the file map #10 (034c4696)
- **core:** Choose merge commit, squash or rebase in the Branch Review #11 (b035c9cd)
- **core:** Keep the move view aligned for code moved inside a file #10 (a291d33c)
- **core:** Show spaces and tabs as faint marks in code #12 (8197837d)
- **core:** Highlight changed whitespace in the diff like VS Code #12 (cdfda571)
- **core:** Show special and invisible characters, like Bitbucket #12 (b75804fe)
- **core:** Show renamed files and functions, drop the move view's signs #12 (e41fd460)
- **core:** Start maximized, F11 for fullscreen #12 (1b0e5fca)
- **core:** Show file titles as a bold name and a dimmer folder #16 (2160a240)
- **core:** Title the file map's cards as a bold name and a dimmer folder #16 (8048cb57)
- **core:** Give every task its own page instead of docked panes (#20) (e73705a4)
- **core:** Stash search and rename, commit box, reorder commits in the History (#22) #21 (191147fa)
- **core:** Lay the Compare page out like the Review page (#23) (0a46ca32)

### Fixes and improvements

- **core:** Stop naming tree-diff in messages and comments #4 (408afb01)
- **core:** Scroll the move view with the mouse wheel #10 (72b705fb)
- **core:** Drop git's colour code from the end of CRLF lines #12 (e993bf3d)
- **core:** Put the move view's files back when the focus ends #17 (635aed93)

All notable changes to graphite are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [0.6.0] - 2026-12-26

### Changed
- **Pages instead of docked panes.** A bar at the top names them: Changes,
  History, Review, Compare, Stashes, Search and Settings (Ctrl+1 to Ctrl+7).
  Each has all its task needs on one screen and keeps what it showed while
  you're on another. There are no tabs to open, close, drag or stack any more;
  drag the gap between two panels to resize them (double-click it to undo).
  A layout saved by an earlier version is no longer used.
- **History** shows the graph over the whole window. Pick a commit and the
  graph moves aside for its message, files and diff; × brings it back.
- **Compare** is laid out like the Review page. Pick From and To on the page
  instead of in a dialog (it starts with the checked-out branch and its usual
  target), then turn between **Commits**, **Diff**, **Code movement** and
  **Raw diff**, the whole patch as text with a Copy patch button. It always
  shows the plain difference between the two, with the lines added and
  deleted: the "Since they diverged" mode and the lists of commits ahead and
  behind are gone. Commits open inside the page, with their files and diff.
- **Search** opens the first match by itself, with the commit around it.
- Commits of a review open inside the review.
- Conflicts open in the merge editor right on the Changes page.
- A bar over every diff names the file and steps to the previous / next one.
  It can stage, unstage or discard the file, or mark it viewed in a review.
- A new look: graphite greys with the logo's violet, panels as rounded cards,
  the Inter font, author initials, a smoother graph, clearer empty pages.
  Text colours meet WCAG AA contrast in both themes.
- Diffs come from plain `git diff`, and moved code from git's
  `--color-moved` (zebra, indentation changes allowed), within a file and
  across files, instead of tree-diff. The diff algorithm is pinned to
  histogram, whatever `diff.algorithm` says, so diffs come out the same
  everywhere (reordered code is laid out like editors do). A move that
  changed a little on the way stays one move (**edited** in the Code
  movement tab), even where git's 20-character rule left part of it
  uncoloured. Local changes include untracked files and unsaved edits as
  before; **⇄ Moved Code** rescans the history once. The tree-diff
  submodule is gone: a plain `git clone` builds.

### Fixed
- After staging a file, the next one is selected, not the one before it.
- The Accept buttons of the merge editor no longer show code through them.
- A review's diff no longer names an unrelated branch that happens to sit at
  the merge base.
- The keys of the file lists and of the repositories work: they lost the
  keyboard right after a click.
- A long squash message no longer pushes the merge dialog off the window.

### Added
- **Code movement**, in place of a commit's diff. On top, a file map: the
  files code moved out of (before) and into (after) as cards listing the moved
  blocks, named by the functions in them (tree-sitter, from the moved lines
  alone), with a curve from each block's old place to its new one; an edited
  move has an "edited" pill. Click a row or a curve (or step with `]m` / `[m`)
  and, under the map, the file the code left (left) and the file it reached
  (right) sit side by side, whole. Every block that moved between the two is
  framed on both sides and joined by its own ribbon; the picked one sits
  level, and clicking another block or ribbon slides the left file to it.
  Lines that changed on the way are red and green with the words that differ
  marked. Moves are found on lines, whatever the language, also between files
  and when the code changed a little on the way. Opens from a **Code
  movement** row above the files of a commit, stash or comparison that moves
  code, and stays open from commit to commit.
- **Repositories** (click the repository's name in the bar, or Ctrl+O): a list
  beside the page, with the git repositories under a folder as a tree that
  folds by folder, with a filter. Click a repository, or move onto it with `↑
  ↓` / `j k`, and it becomes the working repository at once: the page you are
  on switches to it, and its latest commit opens if one was open. Unsaved
  edits hold the switch back. The folder is remembered; by default it is the
  one the current repository is in.
- `graphite <folder>` on a folder that isn't a repository but holds some
  opens its first repository, with the list beside it.
- **Branch Review** (the Review page): the checked-out branch against a
  target branch you pick (local or remote), from their merge base like a
  pull request. **Commits** lists what the branch adds (hash, title,
  description, author, date; click one to open it); **Diff** has the changed
  files and a side-by-side diff. Shows how far ahead / behind the branch is,
  and that uncommitted changes aren't part of it.
- Inline **comments** and **tasks** on the review's diff: click the `+` at
  the left of the gutter (or right-click a line), write it, Ctrl+Enter. Cards
  show under their line; markers in the gutter fold and unfold them. Tasks
  can be resolved, and **Merge…** (check out the target, merge the branch
  into it) waits until none are open. Notes follow their line when the
  branch gets more commits, and are kept per branch in `.git/graphite/review/`.
- **Notes** tab in Branch Review lists every comment and task by file
  (filter: All, Open tasks, All tasks, Comments), with the line it's on.
  Click one to open its file in the Diff tab at that line, card unfolded.
  The "open tasks" and "comments" counts in the header open it too.
  It follows the list / tree view switch: files one after another, or a
  folder tree where folders and files fold.
- A **viewed** checkbox on each file of the review (or Space in the list),
  with a "2 / 13 viewed" count. A file that a later commit changes unchecks
  itself, and its box turns orange until you look at it again.
- The review's changed files follow the list / tree switch too (button at
  the top of the file list): folders fold, and turn green once every file
  in them is viewed.
- **AI Review**: Settings → AI Review connects Claude Code (`claude -p`, read
  tools only), Codex (`codex exec --sandbox read-only`) or any command
  (prompt on stdin, answer on stdout). Its button opens a chat beside the
  diff that reviews the branch with your notes in mind, summarizes it, and
  can leave its own inline comments and tasks.

### Changed
- **Colour each move** in the Code movement tab (a toggle in its header, or `t`;
  remembered): every move gets its own colour on its curve, ribbon and frames,
  so reordered functions are easy to follow. Off, moves stay purple.
- tree-sitter parses only the hunks, never a whole file: changed lines
  (and the merge editor's changed chunks) are coloured, unchanged lines are
  plain text. Opening a big file's diff no longer parses all of it.
- Moves come from one place: git's `--color-moved`, which the **⇄ Moved
  Code** filter uses too. tree-sitter no longer decides what moved (it only
  colours the changed code), so the Code movement tab and the commit list
  agree, and moves of code no parser understands (macros, `#ifdef`s,
  config files) are found too. Moves are no longer named after functions,
  and very small blocks or code identical to other code nearby are not
  reported as moves.
- The diff is git's line diff (histogram, like VS Code) instead of
  tree-diff's alignment by functions: changed lines
  pair up by how alike they are, unlike ones stand alone, and only the
  words that differ are marked. Whitespace-only and re-flowed lines are no
  longer told apart.
- Moves live in the Code movement tab only: the diff shows moved code as deleted
  where it was and added where it went, like any diff. The peek at a move's
  other end, the "⇄ moved to …" chips, the purple moved rows and the purple
  ⇄ file names are gone.

## [0.5.0] - 2026-12-11

### Added
- Take out only some lines of a change: select them (with the mouse, or
  Vim's visual mode) and the change's buttons and right-click menu act on
  the selection: **Remove Selected Lines from Commit…**, Stage / Unstage /
  Discard Selected Lines. A selection can span several changes; the lines
  around it stay as they are.

## [0.4.0] - 2026-12-11

### Added
- **Search History** pane (magnifier in the activity bar): find the commits
  whose changes add or remove matching lines (like `git log -G`), or whose
  message matches. Plain text or regular expressions (`.*`), Match Case
  (`Aa`), files to include, all branches or HEAD only. Results stream in as
  they're found (one git per core), each commit with its matching lines;
  click a line to open that commit's diff right there.
- **Inline blame** (Settings → Editor → Inline Blame), like GitLens and
  gitsigns: who last changed the cursor line and when, at the end of the
  line and in the status bar; hover a line number for the full commit.
  Works in commits, comparisons, and staged / unstaged changes (lines not
  committed yet show as yours).
- **Text Rendering** settings: hinting (Off / Slight / Full), sub-pixel
  positioning, and dark-theme contrast.
- The font pickers have a search box; the editor's lists monospaced fonts
  first, then every other installed font.
- Code moved within a file opens in the same peek as code moved between
  files: click the striped side at either end ("↓ moved from lines 214–215")
  and the other end opens over it, with the trail joining the two.
- **⇄ Moved Code** filter in the graph: only the commits that move code
  (within a file or between files, at least N lines), each labelled with
  its moves ("⇄ 3 moves · 46 lines · across files"). The history is scanned
  in the background, newest first, and remembered in `.git/graphite/moves`,
  so only new commits are ever scanned again.
- Files with code moved into or out of them are purple, with a ⇄, in the
  commit's file list (and in local changes and comparisons), with a tooltip
  saying how many moved blocks they have.

### Changed
- Text looks sharper: slight hinting, letters on whole pixels and no
  contrast boost by default, which matches how GNOME draws text. Variable
  fonts (Ubuntu Sans, Cantarell…) now use their regular weight instead of
  their thinnest.
- Moved code is found on lines too, whatever the language: blocks that left
  one place and came back elsewhere, in the same file or another, also when
  changed a little on the way. Moves inside functions, of declarations, in
  macros and `#if` blocks now show (C especially).
- Bigger diffs load faster (the file views are built in parallel).

### Fixed
- Adding a macro (or other code the parser misreads) made unchanged C
  functions show as moved.
- A function rewritten under the same name in another file showed as moved.
- The "moved from (top level)" labels that pointed nowhere are gone.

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

[0.6.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.6.0
[0.5.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.5.0
[0.4.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.4.0
[0.3.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.3.0
[0.2.1]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.2.1
[0.2.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.2.0
[0.1.0]: https://github.com/AndreiSaldorfean/graphite/releases/tag/v0.1.0
