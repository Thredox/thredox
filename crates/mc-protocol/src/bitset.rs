/// A simple dynamically sized bitset matching Java's `java.util.BitSet` and Minecraft protocol needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BitSet {
    words: Vec<i64>,
}

impl BitSet {
    pub fn new() -> Self {
        Self { words: Vec::new() }
    }

    pub fn with_capacity(bits: usize) -> Self {
        let words = bits.div_ceil(64);
        Self {
            words: vec![0; words],
        }
    }

    pub fn set(&mut self, bit_index: usize, value: bool) {
        let word_index = bit_index / 64;
        let bit_offset = bit_index % 64;
        if word_index >= self.words.len() {
            if !value {
                return;
            }
            self.words.resize(word_index + 1, 0);
        }
        if value {
            self.words[word_index] |= 1i64 << bit_offset;
        } else {
            self.words[word_index] &= !(1i64 << bit_offset);
        }
    }

    pub fn get(&self, bit_index: usize) -> bool {
        let word_index = bit_index / 64;
        let bit_offset = bit_index % 64;
        if word_index >= self.words.len() {
            return false;
        }
        (self.words[word_index] & (1i64 << bit_offset)) != 0
    }

    pub fn words(&self) -> &[i64] {
        &self.words
    }

    pub fn from_words(words: Vec<i64>) -> Self {
        Self { words }
    }
}
