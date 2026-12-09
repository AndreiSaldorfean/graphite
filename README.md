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
staging, unstaging, discarding and editing.

---

## 🚀 Features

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

Planned: a merge resolver, visual mode, search, and a few lazygit favourites.

---

## ⌨️ Keys

| Where | Keys |
| --- | --- |
| Diff view (click to focus) | `h j k l` `w b e` `0 ^ $` `gg G` `{ }` `f t F T ; ,` `Ctrl-d/u/f/b/e/y` `zz zt zb` |
| Changes | `]c` / `[c` next / previous change, `Tab` or `Ctrl-w h/l` other side |
| Editing (working tree) | `i a I A o O`, `d c y` + motion, `dd cc yy`, `x X D C s S J r ~ p P`, `u` / `Ctrl-r`, `:w` or `Ctrl-s` |
| Staging | `dp` stage · `do` discard · `do` in the staged view unstages · or the `+ ↶ −` buttons between the panes |
| Anywhere | `F5` reload |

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
[assets/seti/LICENSE.txt](assets/seti/LICENSE.txt)).
