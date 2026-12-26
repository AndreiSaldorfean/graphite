//! Side-by-side line diffs from plain `git diff`, and the moved code
//! between them from `--color-moved`.

pub mod analysis;
pub mod file_map;
pub mod git;
pub mod highlight;
pub mod map;
pub mod model;
pub mod move_view;
pub mod moved;
pub mod raw;
pub mod rows;
pub mod view;
