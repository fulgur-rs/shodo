//! Bounded preparation reuse within one shape_inputs call. Keys borrow the
//! paragraph's immutable input; only fully initialized instances are shared.
//! `WindowInstances` extends the same reuse across paragraph and line-edge window
//! shapes of every paragraph of a layout context.
use super::instance::{ResolutionWarning, RunInstance};
use crate::{
    font::FontMatch,
    limits::WarningSink,
    style::{
        InlineStyle,
        identity::{InstanceInputs, authored_float, same_variations},
    },
};
use std::{ops::Deref, sync::Arc};

#[cfg(test)]
std::thread_local! {
    pub(super) static BYPASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const ENTRIES: usize = 8;
const BYTES: usize = 16 * 1024;
pub(super) type Resolved = (skrifa::instance::Location, Arc<RunInstance>, f32);

#[derive(Clone, Copy)]
pub(super) struct Key<'items, 'styles> {
    pub(super) found: &'items FontMatch,
    pub(super) style: InstanceInputs<'styles>,
    pub(super) script: [u8; 4],
}
impl Key<'_, '_> {
    fn matches(self, other: Self) -> bool {
        self.script == other.script
            && (std::ptr::eq(self.found, other.found)
                || (self.found.id == other.found.id
                    && self.found.embolden == other.found.embolden
                    && self.found.skew.map(f32::to_bits) == other.found.skew.map(f32::to_bits)
                    && same_variations(
                        &self.found.variations,
                        &other.found.variations,
                        authored_float,
                    )))
            && self.style.same(other.style)
    }
}

struct Entry<'items, 'styles> {
    key: Key<'items, 'styles>,
    resolved: Resolved,
    warning: Option<ResolutionWarning>,
    bytes: usize,
}

pub(super) enum Cached<'cache> {
    Borrowed(&'cache Resolved),
    Owned(Resolved),
}
impl Deref for Cached<'_> {
    type Target = Resolved;
    fn deref(&self) -> &Resolved {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

struct Prepared {
    resolved: Resolved,
    warning: Option<ResolutionWarning>,
    bytes: usize,
}

enum Lookup {
    Hit(usize),
    Retain(Prepared),
    Owned(Resolved),
}

/// Both caches replay warnings on hits and admit the same bounded preparation.
/// Their storage and FIFO eviction policies remain local to each cache.
fn lookup_or_prepare<'items, 'styles, 'resolved>(
    key: Key<'_, '_>,
    features: &Arc<[harfrust::Feature]>,
    entries: impl Iterator<
        Item = Option<(
            Key<'items, 'styles>,
            &'resolved Resolved,
            Option<ResolutionWarning>,
        )>,
    >,
    warnings: &mut WarningSink,
    prepare: impl FnOnce() -> (Resolved, Option<ResolutionWarning>, bool),
) -> Lookup {
    let eligible = eligible(key, features);
    if eligible {
        for (index, entry) in entries.enumerate() {
            if let Some((other, resolved, warning)) = entry
                && key.matches(other)
                && (Arc::ptr_eq(features, &resolved.1.features)
                    || **features == *resolved.1.features)
            {
                if let Some(warning) = warning {
                    warning.emit(warnings);
                }
                return Lookup::Hit(index);
            }
        }
    }
    let (resolved, warning, inline_coords) = prepare();
    if let Some(warning) = warning {
        warning.emit(warnings);
    }
    let bytes = retained_bytes(&resolved);
    if !eligible || !inline_coords || bytes > BYTES {
        Lookup::Owned(resolved)
    } else {
        Lookup::Retain(Prepared {
            resolved,
            warning,
            bytes,
        })
    }
}

pub(super) struct InstanceCache<'items, 'styles> {
    entries: [Option<Entry<'items, 'styles>>; ENTRIES],
    next: usize,
    bytes: usize,
}
impl Default for InstanceCache<'_, '_> {
    fn default() -> Self {
        Self {
            entries: std::array::from_fn(|_| None),
            next: 0,
            bytes: 0,
        }
    }
}
impl<'items, 'styles> InstanceCache<'items, 'styles> {
    pub(super) fn resolve(
        &mut self,
        key: Key<'items, 'styles>,
        features: &Arc<[harfrust::Feature]>,
        warnings: &mut WarningSink,
        prepare: impl FnOnce() -> (Resolved, Option<ResolutionWarning>, bool),
    ) -> Cached<'_> {
        let prepared = match lookup_or_prepare(
            key,
            features,
            self.entries.iter().map(|entry| {
                entry
                    .as_ref()
                    .map(|entry| (entry.key, &entry.resolved, entry.warning))
            }),
            warnings,
            prepare,
        ) {
            Lookup::Hit(index) => {
                return Cached::Borrowed(
                    &self.entries[index]
                        .as_ref()
                        .expect("located instance")
                        .resolved,
                );
            }
            Lookup::Owned(resolved) => return Cached::Owned(resolved),
            Lookup::Retain(prepared) => prepared,
        };
        let Prepared {
            resolved,
            warning,
            bytes,
        } = prepared;
        // FIFO eviction needs no per-hit mutation or clock. All heap payloads
        // retained by the cache, including shared features, are charged below.
        while self.entries[self.next].is_some() || self.bytes + bytes > BYTES {
            if let Some(entry) = self.entries[self.next].take() {
                self.bytes -= entry.bytes;
            }
            if self.bytes + bytes <= BYTES {
                break;
            }
            self.next = (self.next + 1) % ENTRIES;
        }
        let index = self.next;
        self.entries[index] = Some(Entry {
            key,
            resolved,
            warning,
            bytes,
        });
        self.bytes += bytes;
        self.next = (index + 1) % ENTRIES;
        Cached::Borrowed(
            &self.entries[index]
                .as_ref()
                .expect("inserted instance")
                .resolved,
        )
    }
}

/// Large authored vectors are excluded before equality checks.
fn eligible(key: Key<'_, '_>, features: &Arc<[harfrust::Feature]>) -> bool {
    let eligible = key.style.font_variations.len()
        <= BYTES / size_of::<crate::style::FontVariation>()
        && key.found.variations.len() <= BYTES / size_of::<crate::style::FontVariation>()
        && features.len() <= BYTES / size_of::<harfrust::Feature>()
        && key
            .style
            .lang
            .as_ref()
            .is_none_or(|language| language.len() <= BYTES);
    #[cfg(test)]
    let eligible = eligible && !BYPASS.with(std::cell::Cell::get);
    eligible
}

/// The instance inputs of the style that prepared a window entry. Families,
/// features and hyphen strings can be large and must not stay alive solely
/// through this context's window cache.
struct OwnedInstanceInputs {
    font_size: f32,
    font_size_adjust: Option<crate::style::FontSizeAdjust>,
    font_optical_sizing: bool,
    font_variations: Vec<crate::style::FontVariation>,
    lang: Option<String>,
}

impl OwnedInstanceInputs {
    fn new(inputs: InstanceInputs<'_>) -> Self {
        Self {
            font_size: inputs.font_size,
            font_size_adjust: inputs.font_size_adjust,
            font_optical_sizing: inputs.font_optical_sizing,
            font_variations: inputs.font_variations.to_vec(),
            lang: inputs.lang.map(str::to_owned),
        }
    }

    fn view(&self) -> InstanceInputs<'_> {
        InstanceInputs {
            font_size: self.font_size,
            font_size_adjust: self.font_size_adjust,
            font_optical_sizing: self.font_optical_sizing,
            font_variations: &self.font_variations,
            lang: self.lang.as_deref(),
        }
    }

    /// Heap bytes held.
    fn bytes(&self) -> usize {
        self.font_variations.capacity() * size_of::<crate::style::FontVariation>()
            + self.lang.as_ref().map_or(0, String::capacity)
    }
}

struct WindowEntry {
    found: Arc<FontMatch>,
    style: OwnedInstanceInputs,
    script: [u8; 4],
    resolved: Resolved,
    warning: Option<ResolutionWarning>,
    bytes: usize,
}

/// Prepared instances of recent paragraphs and line-edge windows.
///
/// A line scan shapes a window at many break candidates, and each call used
/// to resolve the instance and read the font metrics again although the
/// window repeats an input already prepared. Documents of many short
/// paragraphs (table cells) shape one window per paragraph, so entries are
/// keyed by face and instance inputs alone and serve every paragraph of the
/// context. A face id names one registered face for the lifetime of its layer
/// and layer ids are never reused, so an entry never matches another face.
/// Bounds and eligibility are those of `InstanceCache`.
#[derive(Default)]
pub(crate) struct WindowInstances {
    entries: Vec<WindowEntry>,
    bytes: usize,
}

impl std::fmt::Debug for WindowInstances {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowInstances")
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .finish()
    }
}

impl WindowInstances {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn resolve<'s>(
        &'s mut self,
        found: &Arc<FontMatch>,
        style: &InlineStyle,
        script: [u8; 4],
        features: &Arc<[harfrust::Feature]>,
        warnings: &mut WarningSink,
        prepare: impl FnOnce() -> (Resolved, Option<ResolutionWarning>, bool),
    ) -> Cached<'s> {
        let key = Key {
            found,
            style: style.instance_inputs(),
            script,
        };
        let prepared = match lookup_or_prepare(
            key,
            features,
            self.entries.iter().map(|entry| {
                Some((
                    Key {
                        found: &entry.found,
                        style: entry.style.view(),
                        script: entry.script,
                    },
                    &entry.resolved,
                    entry.warning,
                ))
            }),
            warnings,
            prepare,
        ) {
            Lookup::Hit(index) => return Cached::Borrowed(&self.entries[index].resolved),
            Lookup::Owned(resolved) => return Cached::Owned(resolved),
            Lookup::Retain(prepared) => prepared,
        };
        let Prepared {
            resolved,
            warning,
            bytes,
        } = prepared;
        let style = OwnedInstanceInputs::new(style.instance_inputs());
        let bytes = bytes + style.bytes();
        if bytes > BYTES {
            return Cached::Owned(resolved);
        }
        // FIFO eviction, as in `InstanceCache`; entries stay in insertion order.
        while self.bytes + bytes > BYTES || self.entries.len() == ENTRIES {
            let evicted = self.entries.remove(0);
            self.bytes -= evicted.bytes;
        }
        self.entries.push(WindowEntry {
            found: Arc::clone(found),
            style,
            script,
            resolved,
            warning,
            bytes,
        });
        self.bytes += bytes;
        Cached::Borrowed(&self.entries.last().expect("inserted instance").resolved)
    }
}

fn retained_bytes(resolved: &Resolved) -> usize {
    resolved.1.retained_bytes()
}

#[cfg(test)]
mod tests;
