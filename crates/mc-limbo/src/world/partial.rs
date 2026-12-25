use std::sync::Arc;

use crate::types::ChunkPos;
use crate::world::chunk::{BlockSection, LightSection};

/// Immutable partial chunk delta tracking block and light sections modified since `since_revision`.
#[derive(Debug, Clone)]
pub struct PartialChunkSnapshot {
    inner: Arc<PartialChunkSnapshotInner>,
}

#[derive(Debug)]
struct PartialChunkSnapshotInner {
    pos: ChunkPos,
    min_y: i32,
    height: i32,
    revision: u64,
    since_revision: u64,
    dirty_sections: Vec<(usize, Arc<BlockSection>)>,
    dirty_lights: Vec<(usize, LightSection)>,
}

impl PartialChunkSnapshot {
    pub(crate) fn from_parts(
        pos: ChunkPos,
        min_y: i32,
        height: i32,
        revision: u64,
        since_revision: u64,
        dirty_sections: Vec<(usize, Arc<BlockSection>)>,
        dirty_lights: Vec<(usize, LightSection)>,
    ) -> Self {
        Self {
            inner: Arc::new(PartialChunkSnapshotInner {
                pos,
                min_y,
                height,
                revision,
                since_revision,
                dirty_sections,
                dirty_lights,
            }),
        }
    }

    #[inline]
    pub fn pos(&self) -> ChunkPos {
        self.inner.pos
    }

    #[inline]
    pub fn min_y(&self) -> i32 {
        self.inner.min_y
    }

    #[inline]
    pub fn height(&self) -> i32 {
        self.inner.height
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.inner.revision
    }

    #[inline]
    pub fn since_revision(&self) -> u64 {
        self.inner.since_revision
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner.dirty_sections.is_empty() && self.inner.dirty_lights.is_empty()
    }

    #[inline]
    pub fn dirty_sections(&self) -> &[(usize, Arc<BlockSection>)] {
        &self.inner.dirty_sections
    }

    #[inline]
    pub fn dirty_lights(&self) -> &[(usize, LightSection)] {
        &self.inner.dirty_lights
    }

    /// Returns the indices of block sections changed since `since_revision`.
    pub fn dirty_section_indices(&self) -> Vec<usize> {
        self.inner
            .dirty_sections
            .iter()
            .map(|(idx, _)| *idx)
            .collect()
    }
}
