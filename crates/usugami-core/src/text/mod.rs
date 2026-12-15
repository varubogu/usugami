//! Text storage: piece table, sparse line index and display conversion.

mod display;
mod line_index;
mod piece_table;

pub use display::{DisplayLine, MAX_DISPLAY_LINE_BYTES};
pub use line_index::{BLOCK_SIZE, BlockLineIndex, StreamingIndexBuilder, count_newlines};
pub use piece_table::{Chunks, Edit, PieceTable};
