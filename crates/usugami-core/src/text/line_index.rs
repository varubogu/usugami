//! Sparse newline index.
//!
//! Storing the offset of every line of a multi-gigabyte file would cost
//! hundreds of megabytes, so instead we split the bytes into fixed-size
//! blocks and remember only how many `\n` precede each block. Any query then
//! scans at most one block (64 KiB), which takes a few microseconds.
//!
//! Memory cost: 8 bytes per 64 KiB, i.e. about 128 KiB for a 1 GiB file.

use memchr::memchr_iter;

/// Size of one indexed block in bytes.
pub const BLOCK_SIZE: usize = 64 * 1024;

/// Counts `\n` in `bytes`.
///
/// A plain filter-count is auto-vectorised by LLVM and beats iterator-based
/// searches on text with dense line breaks.
#[inline]
pub fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

/// Cumulative newline counts at every [`BLOCK_SIZE`] boundary of a byte slice.
///
/// The index does not own the bytes; every query takes the same slice the
/// index was built from. Bytes after the last full block (the "tail", always
/// shorter than one block once the index is complete) are scanned on demand,
/// which makes the index usable for append-only buffers as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLineIndex {
    /// `cum[i]` = number of `\n` in `bytes[..i * BLOCK_SIZE]`. Never empty.
    cum: Vec<usize>,
}

impl Default for BlockLineIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockLineIndex {
    pub fn new() -> Self {
        Self { cum: vec![0] }
    }

    /// Builds a complete index of `bytes` in one go.
    pub fn build(bytes: &[u8]) -> Self {
        let mut index = Self::new();
        index.extend_to(bytes, bytes.len());
        index
    }

    /// Number of leading bytes covered by full, indexed blocks.
    #[inline]
    pub fn indexed_len(&self) -> usize {
        (self.cum.len() - 1) * BLOCK_SIZE
    }

    /// Indexes complete blocks of `bytes` until `limit` bytes are covered
    /// (or as close as full blocks allow). Lets callers build the index in
    /// steps to report progress or stay cancellable. Returns [`Self::indexed_len`].
    pub fn extend_to(&mut self, bytes: &[u8], limit: usize) -> usize {
        let limit = limit.min(bytes.len());
        let mut total = *self.cum.last().expect("cum is never empty");
        while self.indexed_len() + BLOCK_SIZE <= limit {
            let start = self.indexed_len();
            total += count_newlines(&bytes[start..start + BLOCK_SIZE]);
            self.cum.push(total);
        }
        self.indexed_len()
    }

    /// Number of `\n` in `bytes[..pos]`.
    pub fn newlines_before(&self, bytes: &[u8], pos: usize) -> usize {
        let block = (pos / BLOCK_SIZE).min(self.cum.len() - 1);
        let start = block * BLOCK_SIZE;
        self.cum[block] + count_newlines(&bytes[start..pos])
    }

    /// Number of `\n` in `bytes[start..end]`.
    pub fn newlines_in(&self, bytes: &[u8], start: usize, end: usize) -> usize {
        // Short ranges are cheaper to count directly than via two lookups.
        if end - start <= BLOCK_SIZE / 4 {
            count_newlines(&bytes[start..end])
        } else {
            self.newlines_before(bytes, end) - self.newlines_before(bytes, start)
        }
    }

    /// Byte offset of the `n`-th (0-based) `\n` in `bytes`, if there is one.
    pub fn nth_newline(&self, bytes: &[u8], n: usize) -> Option<usize> {
        // The last block whose cumulative count is <= n holds the n-th newline
        // (or it is in the unindexed tail that follows that block).
        let block = self.cum.partition_point(|&c| c <= n) - 1;
        let start = block * BLOCK_SIZE;
        let skip = n - self.cum[block];
        memchr_iter(b'\n', &bytes[start..]).nth(skip).map(|i| start + i)
    }
}

/// Builds a [`BlockLineIndex`] from bytes that arrive in arbitrary chunks,
/// e.g. while a document is being streamed to disk.
#[derive(Debug, Default)]
pub struct StreamingIndexBuilder {
    index: BlockLineIndex,
    pos: usize,
    total: usize,
}

impl StreamingIndexBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, mut chunk: &[u8]) {
        while !chunk.is_empty() {
            let room = BLOCK_SIZE - self.pos % BLOCK_SIZE;
            let take = room.min(chunk.len());
            self.total += count_newlines(&chunk[..take]);
            self.pos += take;
            if self.pos.is_multiple_of(BLOCK_SIZE) {
                self.index.cum.push(self.total);
            }
            chunk = &chunk[take..];
        }
    }

    /// Total number of bytes fed so far.
    pub fn len(&self) -> usize {
        self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.pos == 0
    }

    pub fn finish(self) -> BlockLineIndex {
        self.index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        // Irregular line lengths, including empty lines.
        (0..len).map(|i| if i % 7 == 0 || i % 1013 == 3 { b'\n' } else { b'a' }).collect()
    }

    fn naive_nth(bytes: &[u8], n: usize) -> Option<usize> {
        bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').nth(n).map(|(i, _)| i)
    }

    #[test]
    fn counts_match_naive_scan() {
        let bytes = sample(BLOCK_SIZE * 3 + 1234);
        let index = BlockLineIndex::build(&bytes);
        for pos in [0, 1, 7, BLOCK_SIZE - 1, BLOCK_SIZE, BLOCK_SIZE * 2 + 5, bytes.len()] {
            assert_eq!(index.newlines_before(&bytes, pos), count_newlines(&bytes[..pos]), "pos {pos}");
        }
        assert_eq!(index.newlines_in(&bytes, 10, BLOCK_SIZE * 2), count_newlines(&bytes[10..BLOCK_SIZE * 2]));
    }

    #[test]
    fn nth_newline_matches_naive_scan() {
        let bytes = sample(BLOCK_SIZE * 2 + 99);
        let index = BlockLineIndex::build(&bytes);
        let total = count_newlines(&bytes);
        for n in [0, 1, 100, 9362, 9363, total - 1, total, total + 5] {
            assert_eq!(index.nth_newline(&bytes, n), naive_nth(&bytes, n), "n {n}");
        }
    }

    #[test]
    fn blocks_without_newlines() {
        let mut bytes = vec![b'x'; BLOCK_SIZE * 3];
        bytes[5] = b'\n';
        bytes[BLOCK_SIZE * 3 - 1] = b'\n';
        let index = BlockLineIndex::build(&bytes);
        assert_eq!(index.nth_newline(&bytes, 0), Some(5));
        assert_eq!(index.nth_newline(&bytes, 1), Some(BLOCK_SIZE * 3 - 1));
        assert_eq!(index.nth_newline(&bytes, 2), None);
    }

    #[test]
    fn incremental_extension_works_for_appends() {
        let bytes = sample(BLOCK_SIZE * 2 + 10);
        let mut index = BlockLineIndex::new();
        index.extend_to(&bytes, BLOCK_SIZE + 5);
        assert_eq!(index.indexed_len(), BLOCK_SIZE);
        // Queries are correct even when the tail is longer than one block.
        assert_eq!(index.newlines_before(&bytes, bytes.len()), count_newlines(&bytes));
        index.extend_to(&bytes, usize::MAX);
        assert_eq!(index, BlockLineIndex::build(&bytes));
    }

    #[test]
    fn streaming_builder_matches_build() {
        let bytes = sample(BLOCK_SIZE * 2 + 777);
        let mut builder = StreamingIndexBuilder::new();
        for chunk in bytes.chunks(10_007) {
            builder.feed(chunk);
        }
        assert_eq!(builder.len(), bytes.len());
        assert_eq!(builder.finish(), BlockLineIndex::build(&bytes));
    }
}
