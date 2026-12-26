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

**graphite** is a fast, native git viewer written in **Rust**, built around
[tree-diff](https://github.com/AndreiSaldorfean/tree-diff): diffs are aligned by
the code's structure, so moved functions show up as moves instead of an
unrelated deletion and insertion, and re-indented or re-flowed code is told
apart from real changes.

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
| **Changes** | staged, unstaged and conflicted files, with the diff or merge editor beside them |
| **History** | the commit graph; pick a commit for its message, files and diff |
| **Review** | this branch against the one it would merge into: commits, diff, notes, AI chat |
| **Compare** | two branches, tags or commits: pick them at the top, see commits, files and diff |
| **Stashes** | the stashes, each with its files and diff |
| **Search** | text in the history's changes and messages, each match in its commit |

- Commit graph of all branches; click a commit or a stash to see its changes
- Side-by-side diffs from tree-diff: moves across and within files, token-level
  highlights, whitespace-only and re-flowed lines marked as such
- **Local changes**: staged and unstaged files, stage / unstage whole files or
  single changes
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
  commit's menu), either since they diverged like GitHub or tree against tree
- **Search History**: commits whose changes or messages match some text or a
  regular expression, with the matching lines; click one to open it there
- **Inline blame** (a setting), like GitLens / gitsigns
- **Branch Review**: review a local branch like a pull request before you
  push it. Pick the branch it would merge into (e.g. `develop`); the Commits
  and Diff tabs show what it brings in since the merge base. Leave inline
  **comments** and **tasks** on any line; open tasks hold back Merge until
  they're resolved. Notes stay in `.git/graphite/review/`, never pushed.
- **AI Review**: connect Claude Code, Codex or any command in Settings, then
  chat with it beside the diff. It reads the changes with git (read-only),
  takes your comments and tasks into account, sums the branch up, and can
  leave its own inline notes.
- Moved code shown as moved whatever the language, within a file or across
  files, also when it changed a little on the way; **⇄ Moved Code** in the
  History lists only the commits that move code

Planned: more lazygit favourites. See the
[changelog](CHANGELOG.md) for what's in each release.

---

## ⌨️ Keys

| Where | Keys |
| --- | --- |
| Diff view (click to focus) | `h j k l` `w b e` `0 ^ $` `gg G` `{ }` `f t F T ; ,` `Ctrl-d/u/f/b/e/y` `zz zt zb` |
| Changes | `]c` / `[c` next / previous change, `Tab` or `Ctrl-w h/l` other side |
| Editing (working tree) | `i a I A o O`, `d c y` + motion, `dd cc yy`, `x X D C s S J r ~ p P`, `u` / `Ctrl-r`, `:w` or `Ctrl-s` |
| Staging | `dp` stage · `do` discard · `do` in the staged view unstages · or the `+ ↶ −` buttons between the panes |
| Merge editor | `]c` / `[c` or `F7` / `Shift+F7` next / previous conflict, Vim keys in the result, `:w` save, `:wq` mark as resolved |
| Anywhere | `Ctrl+1` … `Ctrl+7` go to a page, `F5` reload |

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
git clone --recursive git@github.com:AndreiSaldorfean/graphite.git
cd graphite
cargo run --release -- /path/to/a/repo
```

tree-diff is a git submodule in `deps/tree-diff`; if you cloned without
`--recursive`, run `git submodule update --init`.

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
