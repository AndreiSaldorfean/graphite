<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.png">
    <img width="760" alt="graphite" src="assets/banner.png">
  </picture>
</h1>

![GitHub forks](https://img.shields.io/github/forks/AndreiSaldorfean/graphite?style=flat)
![GitHub Repo stars](https://img.shields.io/github/stars/AndreiSaldorfean/graphite?style=flat)
![GitHub Issues or Pull Requests](https://img.shields.io/github/issues/AndreiSaldorfean/graphite?style=flat)
![GitHub License](https://img.shields.io/github/license/AndreiSaldorfean/graphite?style=flat)
![GitHub last commit](https://img.shields.io/github/last-commit/AndreiSaldorfean/graphite)

> **v0.0.0 — experimental.** Things move fast and may break.

## 📌 Description

**graphite** is a native Git viewer written in **Rust**. Its diffs are git's
own, side by side. What a line diff can't say is in **Code movement**: which
code moved, within a file or to another, and which functions were renamed,
extracted, inlined or got another signature, each shown before and after.

Git's histogram diff and `--color-moved` find the moved lines, in any
language. Tree-sitter finds the refactorings, in the languages it knows.
See [how, and the research behind it](docs/code-movement-and-overview.md).

It is for looking at changes, not for running git: commit, rebase and push
from your terminal; graphite picks the new state up when its window gets focus
again. The only things it writes are what reviewing local changes needs:
staging, unstaging, discarding, editing and amending.

---

## 🚀 Features

Everything is on a page of its own, named in the bar at the top. A page has all
its task needs on one screen, and is as you left it when you come back:

| Page | What's on it |
| --- | --- |
| **Changes** | staged, unstaged and conflicted files, with the diff or merge editor beside them, and a box under them to commit (or amend) what is staged |
| **History** | the commit graph; pick a commit for its message, files and diff; edit a commit's message, or move it up or down the branch |
| **Review** | this branch against the one it would merge into: commits, diff, code movement, overview, notes, AI chat |
| **Compare** | what differs between two branches, tags or commits: pick From and To, then see the commits, the diff file by file, code movement, or the raw diff |
| **Stashes** | the stashes, each with its files and diff; search them, and rename one (double-click, F2 or Rename) without moving it in the list |
| **Search** | text in the history's changes and messages, each match in its commit |

- Commit graph of all branches; click a commit or a stash to see its changes
- **Rewrite the branch** from the graph's menu (right-click a commit): Edit
  Commit Message… (`R`, or Edit message over the commit), Move Up / Move Down
  (`Alt+↑` / `Alt+↓`) to change the order, or drag a commit to its new place
  along the branch. What can't be done says why (a merge in the way, a rebase
  in progress, not on this branch): under the menu item, beside the pointer
  while dragging, and over the graph if it's tried. The commits after it are made
  again on top, in memory: the working tree and index aren't touched, and
  nothing changes if moving it conflicts. A pushed commit asks first, as
  the remote will need a force push
- Side-by-side line diffs from `git diff` (histogram, like VS Code): changed lines that are
  alike sit side by side with the words that differ marked. The file's
  title is its name in bold, then its folder smaller and dimmer
  (`frame.c  src/proto`), as in Code movement's cards and files
- **Local changes**: staged and unstaged files, stage / unstage whole files or
  single changes, then commit them: write the message under the list and
  press Commit (or Ctrl+Enter). Amend puts them, and the message, into the
  last commit instead. It runs `git commit`, so hooks and signing apply
- **Vim keys** in the diff view: motions, counts, operators (`d c y`), insert
  mode, undo / redo, `:w`
- Edit the working-tree side in place; the diff re-aligns as you type
- Vim's diff commands: `dp` stages the change under the cursor, `do`
  discards it (or unstages it, in the staged view)

- **Graph**: a branch picker to follow one branch, tag or commit; amend the
  staged changes into any commit (Shift+A), like lazygit
- Select several files, stage or **discard** them together (with a
  confirmation)
- Dark and light themes, and list or tree views with file type icons. Drag the
  gap between two panels to resize them

- **Merge editor** for conflicts from a merge, rebase, cherry-pick or revert:
  Incoming and Current side by side, the editable Result below, one-click
  Accept Current / Incoming / Both / Base, then Mark as Resolved and Commit
  Merge (or Continue / Abort). Start a merge from the graph's menu too.
- **Remove from a commit**: a file or a single change, kept as a local change
  or deleted for good; later commits are replayed on top
- **Compare** any two branches, tags or commits (the Compare page, or a
  commit's menu), laid out like the Review page. It shows the plain
  difference between the two as they are, what `git diff A B` prints, with
  the lines added and deleted. **Commits** lists what To has and From
  doesn't, **Diff** each file side by side, **Code movement** the moved code,
  and **Raw diff** the whole patch as text, to read, select or copy. When
  From has commits of its own, a line at the top says so, as their changes
  show as removed. (For what a branch did since it branched off, use Review)
- **Search History**: commits whose changes or messages match some text or a
  regular expression, with the matching lines; click one to open it there
- **GitHub and Bitbucket** (Cloud and Data Center): merge and squash commits
  show the pull request they came from, `#12`; click it, in any list of
  commits or over the commit, to open its description and review comments in
  the browser. Hover it for the title. The commits a pull request brought in
  show its number too, more quietly, and so does inline blame: click it at the
  end of the line, or right-click any line to open its pull request or show
  its commit in the History. Authors have their pictures from there.
  The numbers come from the commit messages, even offline, and from the site's
  list of merged pull requests, which also knows reworded commits. Private
  repositories use the sign-in of the GitHub CLI or git's saved password, or
  a token you give in Settings (kept in `~/.config/graphite/accounts.json`,
  readable only by you). graphite only reads, and Settings turns it off
- **Inline blame** (a setting), like GitLens / gitsigns. Rest the pointer on a
  line number, or on the blame at the end of the line, for a card with the
  commit, its pull request and its hash. Open the commit from there, with a
  click on the blame, or with `gb`: it opens at that very line, also if the
  file had another name. On a line the commit on show changed, that goes to
  the change before it, so repeating it walks through the line's history.
  `Alt+←` / `Alt+→` (or the arrows over the diff, or the mouse's back and
  forward buttons) go back to where you blamed from, scrolled as it was, and
  forward again
- **Changed words** marked in each edited line: blue where something was
  replaced (only the part of a name that differs, the `V2` of
  `MACRO_NAME_V2`), green / red where it was only added or removed
- **Changed whitespace** highlighted in the diff like changed words, as VS
  Code does: re-indented lines show the indentation added or removed, a tab
  swapped for spaces shows both. Optionally, whitespace drawn as faint `·`
  (spaces) and `→` (tabs), like VS Code's Render Whitespace (Settings:
  Off, the default, Boundary or All)
- **Special characters** (the ¶ button over a diff, or Settings), like
  Bitbucket: every space `·` and tab `→`, CRLF line endings `↵`, and the
  characters you can't otherwise see, no-break spaces `°` and zero-width,
  direction and control characters `▯`, on amber
- **Branch Review**: review a local branch like a pull request before you
  push it. Pick the branch it would merge into (e.g. `develop`); the Commits
  and Diff tabs show what it brings in since the merge base. Leave inline
  **comments** and **tasks** on any line; open tasks hold back Merge until
  they're resolved. **Merge…** asks how, as GitHub does: a merge commit,
  **squash and merge** (one commit, its message editable; nothing changes
  if it would conflict) or **rebase and merge** (the commits replayed on
  the target, which fast-forwards; on conflicts, resolve, Continue and
  Merge… again). The **Notes** tab lists them all, to resolve, edit or
  delete there or to open in the diff. Notes stay in `.git/graphite/review/`, never pushed.
  Its **Code movement** tab takes the whole branch as one squashed commit
  (merge base → head), so code cut in one commit and pasted in another
  shows up as a move.
- **Overview** (the Review page's first tab): the functions the branch changes,
  and who uses each, over its diff, as a graph to follow up to the tests or down to what the
  function relies on. **Look in the whole repository** also searches files
  the branch doesn't change. **Test runs** compares recorded results from
  before and after. Links are found by name, so take them as hints.
- **AI Review**: connect Claude Code, Codex or any command in Settings, then
  chat with it beside the diff. It reads the changes with git (read-only),
  takes your comments and tasks into account, writes a report (shown as
  Markdown) and leaves its findings as inline comments on their lines. What
  it would fix before merging can be made a task with one click.
  **Explain this change** in Overview asks it about one function.
- Moved code found whatever the language, within a file or across files,
  wherever git's `--color-moved` sees it (blocks of 20 letters and digits
  or more, indentation may change), also when it changed a little on the
  way; **⇄ Code movement** in the
  History lists only the commits that move code
- **Refactorings** beside the moves: functions renamed, extracted, inlined,
  pulled up or pushed down, and changed signatures (Rust, C, Go, Java,
  JavaScript, TypeScript, Python). A **⇄** beside a line in any diff marks
  one: click it to compare before and after in Code movement. They are
  likely matches, not certain ones; **Filters → Hide refactorings** leaves
  them out
- **Renamed files** show as one file, `R`, with where they came from after
  the name (`io.c ← rx.c`), in a commit's files as in a comparison
- **Code movement** (the row above the files of a commit, a stash or the
  local changes, and a tab of the Review and Compare pages)
  a file map, the files code left (before) and reached (after) as cards
  listing the moved blocks by function name, a curve from each block's old
  place to its new one. Under the map, the whole old file (left) and new
  file (right): every block that moved between them framed on both sides
  and joined by its own ribbon. Code moved inside one file keeps the two
  sides aligned as the diff pairs them, a hatched gap opposite what only
  one side has; across files, the picked move sits level. Clicking a block
  or a ribbon focuses its move: its two ends glide level and the rest fades,
  until you click elsewhere in the code or press `Esc`. Click a block or a
  ribbon to pick it. A line edited on the way shows only its changed words
  marked; a line only one end has is red or green (no `−` / `+`). A function renamed on the way moves
  whole, its header an edited line, and each card names it as it was at
  that end. **Colour each move** (or `t`) gives every move its
  own colour, to follow reordered code. Above the files, the picked block's
  line, highlighted like the code, and where it went, with each file's
  icon. Click a move's row or curve to **compare** its two cards: the rest
  of the map fades and the move's two rows sit level (the row clicked stays
  where it was). Click a card's file name (or press `f` on a move) to
  compare it with a card on the other side that its moves reach; click an empty spot or press `Esc` to see
  every file again. Right-click a card for **Open Diff** (that file's
  diff) or **Compare with**. **Filters** narrows the map down: hide
  moves within a file (only code that went to another file), only moves
  edited on the way, hide blocks under N lines (a lone brace, a
  declaration), or only files and blocks whose names contain some text;
  they're kept with the settings
- **Repositories** (click the repository's name in the bar): every git
  repository under a folder, listed beside the page as a folder tree
  (repositories inside repositories too). Picking one, with a click or by
  moving onto it with `↑ ↓` / `j k`, makes it the working repository at once.
  `graphite <folder>` on a folder that isn't a repository opens it there, e.g.
  `graphite tree-diff-test-suite/build` to step through the
  [tree-diff test cases](https://github.com/AndreiSaldorfean/tree-diff-test-suite)

Planned: more lazygit favourites. See the
[changelog](CHANGELOG.md) for what's in each release.

---

## ⌨️ Keys

| Where | Keys |
| --- | --- |
| Diff view (click to focus) | `h j k l` `w b e` `0 ^ $` `gg G` `{ }` `f t F T ; ,` `Ctrl-d/u/f/b/e/y` `zz zt zb` |
| Changes | `]c` / `[c` next / previous change, `Tab` or `Ctrl-w h/l` other side |
| Editing (working tree) | `i a I A o O`, `d c y` + motion, `dd cc yy`, `x X D C s S J r ~ p P`, `u` / `Ctrl-r`, `:w` or `Ctrl-s` |
| Blame (when it's on) | `gb` open the commit that last changed the line, or the one before if it's on show; `Alt+←` / `Alt+→` back to where you blamed from, and forward |
| Staging | `dp` stage · `do` discard · `do` in the staged view unstages · or the `+ ↶ −` buttons between the panes |
| Merge editor | `]c` / `[c` or `F7` / `Shift+F7` next / previous conflict, Vim keys in the result, `:w` save, `:wq` mark as resolved |
| Code movement | `]m` / `[m` (or `F8` / `Shift+F8`) next / previous move; click a card's row, a curve, a block or a ribbon: that move; `j` / `k`, `Ctrl+d` / `Ctrl+u` scroll the files; `t` colour each move; `Enter` open the move's new place in its diff, `o` its old place; the mouse wheel scrolls the files; `f` compare the move's two cards, `Esc` every file again; click a row: its move, its two rows level, the rest faded; click a card's file name: compare it; right-click a card: Open Diff, Compare with |
| Repositories | `↑ ↓` / `j k` go to (and open) the next repository, `← →` / `h l` fold and unfold, `Enter` folds a folder |
| Anywhere | `Ctrl+1` … `Ctrl+7` go to a page, `Ctrl+O` list the repositories, `F5` reload, `F11` fullscreen |

---

## 📦 Install

Download `graphite-<version>-x86_64-linux.tar.gz` from the
[releases](https://github.com/AndreiSaldorfean/graphite/releases), then:

```sh
tar xzf graphite-*-x86_64-linux.tar.gz
cd graphite-*-x86_64-linux
./install.sh                # into ~/.local (or: sudo PREFIX=/usr/local ./install.sh)
graphite /path/to/a/repo
```

It needs `git` on your PATH (for amending). `./install.sh --uninstall` removes
it.

---

## 🛠️ Build

```sh
git clone git@github.com:AndreiSaldorfean/graphite.git
cd graphite
cargo run --release -- /path/to/a/repo
```

graphite runs `git` for its diffs, so git needs to be on your PATH.

To install it with its icon and launcher entry (Linux):

```sh
cargo install --path .          # puts `graphite` on your PATH
./scripts/install-desktop.sh    # desktop entry + icons under ~/.local/share
```

---

## 📄 License

MIT, see [LICENSE](LICENSE). File type icons are VS Code's
[Seti](https://github.com/jesseweed/seti-ui) icon theme (MIT, see
[assets/seti/LICENSE.txt](assets/seti/LICENSE.txt)). The interface font is
[Inter](https://rsms.me/inter/) (OFL, see
[assets/inter/LICENSE.txt](assets/inter/LICENSE.txt)).
