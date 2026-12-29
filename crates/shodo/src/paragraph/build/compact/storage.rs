//! Storage choices for short text, script runs and grapheme clusters.
use super::{Glyph, LayoutUnit, ShapedRun};

pub(crate) enum Runs {
    One(ShapedRun),
    Many(Box<[ShapedRun]>),
}

impl std::ops::Deref for Runs {
    type Target = [ShapedRun];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::One(run) => std::slice::from_ref(run),
            Self::Many(runs) => runs,
        }
    }
}

const INLINE_BYTES: usize = 22;

/// Fit small UTF-8 labels in the space of three words on 64-bit targets.
/// Only readers of the actual text need to validate the byte slice.
pub(crate) enum Text {
    Inline { len: u8, bytes: [u8; INLINE_BYTES] },
    Owned(Box<str>),
}

impl Text {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => usize::from(*len),
            Self::Owned(s) => s.len(),
        }
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        if s.len() <= INLINE_BYTES {
            let mut bytes = [0; INLINE_BYTES];
            bytes[..s.len()].copy_from_slice(s.as_bytes());
            Self::Inline {
                len: s.len() as u8,
                bytes,
            }
        } else {
            Self::Owned(s.into())
        }
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Inline { len, bytes } => {
                std::str::from_utf8(&bytes[..usize::from(*len)]).expect("copied from UTF-8")
            }
            Self::Owned(s) => s,
        }
    }
}

/// One entry per grapheme, including a base with combining marks.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cluster {
    pub(crate) advance: LayoutUnit,
    pub(crate) first: u16,
    pub(crate) run: u8,
    pub(crate) flags: u8,
}

pub(crate) enum Clusters {
    /// Explicit cluster count. Only valid after checking every glyph start.
    Direct(u16),
    /// Independent advances and flags for multi-glyph clusters.
    Indexed(Box<[Cluster]>),
}

impl Clusters {
    pub(super) fn new(count: usize, glyphs: usize) -> Option<Self> {
        use std::cmp::Ordering::*;
        match count.cmp(&glyphs) {
            Less => Some(Self::Indexed(
                vec![Cluster::default(); count].into_boxed_slice(),
            )),
            Equal => Some(Self::Direct(count.try_into().ok()?)),
            Greater => None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Direct(n) => usize::from(*n),
            Self::Indexed(entries) => entries.len(),
        }
    }

    pub(super) fn at(&self, glyphs: &[Glyph], i: usize) -> Cluster {
        match self {
            Self::Indexed(entries) => entries[i],
            Self::Direct(_) => {
                let g = glyphs[i];
                Cluster {
                    advance: g.advance,
                    first: i as u16,
                    run: g.run,
                    flags: g.flags,
                }
            }
        }
    }

    pub(super) fn put(&mut self, glyphs: &mut [Glyph], i: usize, c: Cluster) -> Option<()> {
        match self {
            Self::Indexed(entries) => entries[i] = c,
            Self::Direct(_) => {
                // A mark and a ligature can cancel in the total count.
                // Check every start before publishing a one-to-one table.
                if usize::from(c.first) != i {
                    return None;
                }
                glyphs[i].run = c.run;
                glyphs[i].flags = c.flags;
            }
        }
        Some(())
    }

    pub(super) fn flag(&mut self, glyphs: &mut [Glyph], i: usize, flag: u8) {
        match self {
            Self::Indexed(entries) => entries[i].flags |= flag,
            Self::Direct(_) => glyphs[i].flags |= flag,
        }
    }
}
