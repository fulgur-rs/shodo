//! Cluster matching, CSS range ranking, and shared fallback configuration.

use super::{BlobCharge, FontCollection, FontData, FontFaceDescriptor, FontId, LayerState, check};
#[cfg(test)]
use crate::limits::{LimitKind, Limits};
use crate::style::{FontFamily, FontStyle, FontSynthesis, FontVariation, GenericFamily};
use crate::unicode::default_ignorable as ignored;
use fontique::{FontInfo, SourceId, SourceInfo, SourceKind};
use skrifa::{FontRef, MetadataProvider};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

mod cluster;
pub(super) mod prepared;
pub(crate) use cluster::FontCluster;

const MAX_CACHE_KEY_BYTES: usize = 4096;
/// At smaller capacities a bounded scan costs less than heap maintenance.
const MIN_EVICTION_HEAP: usize = 64;

/// Requested glyph presentation. Auto honors VS15/VS16 and UTS #51 defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontPresentation {
    #[default]
    Auto,
    Text,
    Emoji,
}

/// A resolved style query for one extended grapheme cluster. `script` is an
/// ISO 15924 tag; `language` is a BCP 47 language tag supplied by the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct FontQuery {
    pub families: Vec<FontFamily>,
    pub weight: f32,
    pub width: f32,
    pub style: FontStyle,
    pub script: [u8; 4],
    pub language: Option<String>,
    pub presentation: FontPresentation,
    pub synthesis: FontSynthesis,
}
impl Default for FontQuery {
    fn default() -> Self {
        Self {
            families: vec![FontFamily::Generic(GenericFamily::SansSerif)],
            weight: 400.,
            width: 100.,
            style: FontStyle::Normal,
            script: *b"Latn",
            language: None,
            presentation: FontPresentation::Auto,
            synthesis: FontSynthesis::default(),
        }
    }
}

impl FontQuery {
    pub(crate) fn normalized(mut self) -> Self {
        (self.weight, self.width, self.style) =
            Self::normalized_attributes(self.weight, self.width, self.style);
        if let Some(language) = &mut self.language {
            language.make_ascii_lowercase();
        }
        self
    }

    /// Shared by owned queries and borrowed style keys.
    pub(crate) fn normalized_attributes(
        weight: f32,
        width: f32,
        mut style: FontStyle,
    ) -> (f32, f32, FontStyle) {
        if let FontStyle::Oblique(angle) = &mut style {
            *angle = finite(*angle, 14.).clamp(-90., 90.);
        }
        (
            finite(weight, 400.).clamp(1., 1000.),
            finite(width, 100.).max(0.01),
            style,
        )
    }
}

/// The selected stable face and the adjustments needed by a shaper/renderer.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(test), derive(Clone))]
pub struct FontMatch {
    pub id: FontId,
    pub variations: Vec<FontVariation>,
    pub embolden: bool,
    pub skew: Option<f32>,
}

#[cfg(test)]
impl Clone for FontMatch {
    fn clone(&self) -> Self {
        if !self.variations.is_empty() {
            matching_tests::record_variation_clone();
        }
        Self {
            id: self.id,
            variations: self.variations.clone(),
            embolden: self.embolden,
            skew: self.skew,
        }
    }
}

struct CachedQuery {
    value: FontQuery,
    hash: u64,
}

pub(super) struct CacheEntry {
    query: std::sync::Arc<CachedQuery>,
    cluster: Box<str>,
    result: Option<std::sync::Arc<FontMatch>>,
    hash: u64,
    used: std::sync::atomic::AtomicU64,
}
impl CacheEntry {
    fn last_used(&self) -> u64 {
        #[cfg(test)]
        eviction_tests::record_stamp_read();
        self.used.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Compares against `query` as if its script were `script`, so callers
    /// that vary only the script per cluster need not clone the query.
    fn matches_key(&self, query: &FontQuery, script: [u8; 4], cluster: &str) -> bool {
        #[cfg(test)]
        matching_tests::record_key_comparison();
        let own = &self.query.value;
        *self.cluster == *cluster
            && own.script == script
            && own.families == query.families
            && own.weight == query.weight
            && own.width == query.width
            && own.style == query.style
            && own.language == query.language
            && own.presentation == query.presentation
            && own.synthesis == query.synthesis
    }
}

/// Bounded LRU of cluster matches. Lookup is a hash probe plus one key
/// comparison; hits only bump a recency counter and never move entries.
///
/// Memory is what a cache like this is easy to waste, so entries stay small:
/// every entry of one style shares a single `Arc<CachedQuery>` (a document
/// typically uses a handful of distinct queries but caches hundreds of
/// clusters), the cluster is a `Box<str>`, and the font generation lives once
/// on the cache instead of on each entry. A generation change drops every
/// entry, which could never be hit again anyway. The per-entry overhead of the
/// index is one `u64` hash, one `u64` recency stamp and a `u64 -> u32` bucket,
/// plus one (stamp, slot) pair when the eviction heap is used. All are bounded by
/// `match_cache_entries`. A 64-bit hash collision between two
/// different keys just replaces the older entry, which is safe for a cache.
#[derive(Default)]
pub(super) struct MatchCache {
    slots: Vec<std::sync::Arc<CacheEntry>>,
    index: CacheIndex<u32>,
    eviction: BinaryHeap<Reverse<(u64, usize)>>,
    clock: std::sync::atomic::AtomicU64,
    generations: Option<(u64, Option<u64>)>,
    // Count shared slots only. A thread can keep an evicted entry alive.
    queries: CacheIndex<(std::sync::Arc<CachedQuery>, usize)>,
}

type CacheIndex<T> = HashMap<u64, T, std::hash::BuildHasherDefault<PreHashed>>;

/// The index keys are already well-mixed 64-bit hashes.
#[derive(Default)]
pub(super) struct PreHashed(u64);
impl std::hash::Hasher for PreHashed {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 << 8) | u64::from(*b);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

fn query_hash(query: &FontQuery) -> impl std::hash::Hasher + Clone {
    use std::hash::Hash;
    // f32 equality treats -0.0 == 0.0; hash them identically.
    let bits = |x: f32| if x == 0.0 { 0 } else { x.to_bits() };
    // This bounded cache always verifies the full key. Its thread-local
    // front uses the high byte of a 64-bit hash. FxHasher is word-sized,
    // so keep a full-width hash on 32-bit targets.
    #[cfg(target_pointer_width = "64")]
    let mut h = rustc_hash::FxHasher::default();
    #[cfg(not(target_pointer_width = "64"))]
    let mut h = std::hash::BuildHasher::build_hasher(&foldhash::fast::FixedState::default());
    query.families.len().hash(&mut h);
    for family in &query.families {
        match family {
            FontFamily::Named(name) => (0u8, name).hash(&mut h),
            FontFamily::Generic(generic) => (1u8, generic).hash(&mut h),
        }
    }
    bits(query.weight).hash(&mut h);
    bits(query.width).hash(&mut h);
    match query.style {
        FontStyle::Normal => 0u8.hash(&mut h),
        FontStyle::Italic => 1u8.hash(&mut h),
        FontStyle::Oblique(angle) => (2u8, bits(angle)).hash(&mut h),
    }
    query.language.hash(&mut h);
    (query.presentation as u8).hash(&mut h);
    let s = query.synthesis;
    (s.weight, s.style, s.small_caps).hash(&mut h);
    h
}

#[derive(Clone, Copy)]
struct KeyHashes {
    query: u64,
    entry: u64,
}

fn finish_key(mut h: impl std::hash::Hasher, script: [u8; 4], cluster: &str) -> KeyHashes {
    use std::hash::Hash;
    #[cfg(test)]
    work_tests::record_hash(cluster.len());
    script.hash(&mut h);
    let query = h.finish();
    cluster.hash(&mut h);
    KeyHashes {
        query,
        entry: h.finish(),
    }
}

impl MatchCache {
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    fn sync(&mut self, generations: (u64, Option<u64>)) {
        if self.generations != Some(generations) {
            self.slots = Vec::new();
            self.index = Default::default();
            self.eviction = BinaryHeap::new();
            self.queries = Default::default();
            self.generations = Some(generations);
        }
    }
    fn get(
        &self,
        generations: (u64, Option<u64>),
        hash: u64,
        query: &FontQuery,
        script: [u8; 4],
        cluster: &str,
    ) -> Option<std::sync::Arc<CacheEntry>> {
        #[cfg(test)]
        matching_tests::record_shared_lookup();
        if self.generations != Some(generations) {
            return None;
        }
        let slot = *self.index.get(&hash)? as usize;
        let entry = self.slots.get(slot)?;
        if !entry.matches_key(query, script, cluster) {
            return None;
        }
        let stamp = self
            .clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        // Readers can finish out of order; never move an entry's stamp back.
        entry
            .used
            .fetch_max(stamp, std::sync::atomic::Ordering::Relaxed);
        Some(entry.clone())
    }

    fn intern(&mut self, hash: u64, query: FontQuery) -> std::sync::Arc<CachedQuery> {
        use std::collections::hash_map::Entry;
        #[cfg(test)]
        matching_tests::record_intern_probe();
        match self.queries.entry(hash) {
            Entry::Occupied(mut entry) => {
                let (shared, count) = entry.get_mut();
                if shared.value == query {
                    *count += 1;
                    shared.clone()
                } else {
                    // A different query with this hash gets its own allocation.
                    std::sync::Arc::new(CachedQuery { value: query, hash })
                }
            }
            Entry::Vacant(entry) => {
                let shared = std::sync::Arc::new(CachedQuery { value: query, hash });
                entry.insert((shared.clone(), 1));
                shared
            }
        }
    }

    fn replace(&mut self, slot: usize, entry: std::sync::Arc<CacheEntry>) {
        let old = &self.slots[slot].query;
        if let Some((shared, count)) = self.queries.get_mut(&old.hash)
            && std::sync::Arc::ptr_eq(old, shared)
        {
            *count -= 1;
            if *count == 0 {
                self.queries.remove(&old.hash);
            }
        }
        self.slots[slot] = entry;
    }

    /// Build the heap only when a full cache first needs to evict. Hits
    /// and same-slot replacements can only increase a stamp, so each heap
    /// key is a lower bound. Refresh stale minima until the minimum is
    /// exact. Each refresh pays for at least one hit or replacement and
    /// readers still only update the atomic stamp.
    fn eviction_slot(&mut self, stamp: u64) -> Option<usize> {
        if self.slots.len() < MIN_EVICTION_HEAP {
            return self
                .slots
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used())
                .map(|(i, _)| i);
        }
        if self.eviction.is_empty() {
            self.eviction = self
                .slots
                .iter()
                .enumerate()
                .map(|(i, e)| Reverse((e.last_used(), i)))
                .collect();
        }
        loop {
            let mut oldest = self.eviction.peek_mut()?;
            let Reverse((bound, slot)) = *oldest;
            let actual = self.slots[slot].last_used();
            if bound == actual {
                *oldest = Reverse((stamp, slot));
                return Some(slot);
            }
            *oldest = Reverse((actual, slot));
        }
    }

    fn insert(
        &mut self,
        cap: usize,
        generations: (u64, Option<u64>),
        query: FontQuery,
        cluster: &str,
        hashes: KeyHashes,
        result: Option<std::sync::Arc<FontMatch>>,
    ) -> std::sync::Arc<CacheEntry> {
        self.sync(generations);
        let stamp = self
            .clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let entry = std::sync::Arc::new(CacheEntry {
            query: self.intern(hashes.query, query),
            cluster: cluster.into(),
            result,
            hash: hashes.entry,
            used: std::sync::atomic::AtomicU64::new(stamp),
        });
        if let Some(&slot) = self.index.get(&entry.hash) {
            // Same hash: an equal key was concurrently inserted, or a
            // 64-bit collision. Either way keep exactly one entry.
            self.replace(slot as usize, entry.clone());
            return entry;
        }
        if self.slots.len() >= cap {
            let Some(victim) = self.eviction_slot(stamp) else {
                return entry;
            };
            self.index.remove(&self.slots[victim].hash);
            self.index.insert(entry.hash, victim as u32);
            self.replace(victim, entry.clone());
        } else {
            self.index.insert(entry.hash, self.slots.len() as u32);
            self.slots.push(entry.clone());
        }
        entry
    }
}

/// A small per-thread front for [`MatchCache`].
///
/// Every shared hit takes the cache's read lock and bumps two atomic recency
/// stamps. When several threads build paragraphs against one collection,
/// those writes bounce the same cache lines between cores, and a hit costs
/// more than on one thread. Most clusters repeat a key the same thread just
/// matched, so each thread first probes a two-way table of recent
/// entries that only it writes.
///
/// A slot is valid for one layer (layer ids are never reused) and one pair of
/// generations, and a probe compares the full key, so a hit returns exactly
/// what the shared cache would. Results are a pure function of the key while
/// the generations are unchanged, so an entry evicted from the shared cache
/// stays correct here. A collection that caches at most `n` matches uses at
/// most `n` slots, so the front never keeps more of its entries than the
/// shared cache may. Each slot keeps a private copy of the result, so
/// handing it out does not touch a reference count shared with other threads.
/// Hits here do not refresh the shared entry's recency.
pub(super) mod thread_cache {
    use super::{CacheEntry, FontMatch, FontQuery};
    use std::cell::RefCell;
    use std::sync::Arc;

    const SLOTS: usize = 256;

    struct Slot {
        layer: u32,
        generations: (u64, Option<u64>),
        entry: Arc<CacheEntry>,
        result: Option<Arc<FontMatch>>,
    }

    std::thread_local! {
        static SLOTS_BY_HASH: RefCell<Vec<Option<Slot>>> = const { RefCell::new(Vec::new()) };
    }

    /// The slot of `hash` for a collection that caches at most `cap`
    /// matches: such a collection never occupies more than `cap` slots here.
    fn index(hash: u64, cap: usize) -> usize {
        // The low bits also pick the shared index bucket; use the high ones.
        (hash >> 56) as usize % cap.clamp(1, SLOTS)
    }

    pub(in crate::font) fn get(
        cap: usize,
        layer: u32,
        generations: (u64, Option<u64>),
        hash: u64,
        query: &FontQuery,
        script: [u8; 4],
        cluster: &str,
    ) -> Option<Option<Arc<FontMatch>>> {
        SLOTS_BY_HASH.with(|slots| {
            let slots = slots.borrow();
            let at = index(hash, cap);
            let probe = |i: usize| {
                let slot = slots.get(i)?.as_ref()?;
                (slot.layer == layer
                    && slot.generations == generations
                    && slot.entry.hash == hash
                    && slot.entry.matches_key(query, script, cluster))
                .then(|| slot.result.clone())
            };
            probe(at).or_else(|| probe(at ^ 1))
        })
    }

    /// Remember `entry` for this thread and return its result.
    pub(in crate::font) fn insert(
        cap: usize,
        layer: u32,
        generations: (u64, Option<u64>),
        entry: Arc<CacheEntry>,
    ) -> Option<Arc<FontMatch>> {
        let result = entry.result.as_deref().map(|found| {
            Arc::new(FontMatch {
                id: found.id,
                variations: found.variations.clone(),
                embolden: found.embolden,
                skew: found.skew,
            })
        });
        SLOTS_BY_HASH.with(|slots| {
            let mut slots = slots.borrow_mut();
            if slots.is_empty() {
                slots.resize_with(SLOTS, || None);
            }
            let at = index(entry.hash, cap);
            // Keep a displaced entry only within its own layer and generation.
            // An odd capacity leaves one unpaired slot at the end.
            let other = at ^ 1;
            if other < cap
                && slots[at]
                    .as_ref()
                    .is_some_and(|slot| slot.layer == layer && slot.generations == generations)
            {
                slots.swap(at, other);
            }
            slots[at] = Some(Slot {
                layer,
                generations,
                entry,
                result: result.clone(),
            });
        });
        result
    }

    /// Entries this thread holds.
    #[cfg(test)]
    pub(in crate::font) fn len() -> usize {
        SLOTS_BY_HASH.with(|slots| slots.borrow().iter().flatten().count())
    }

    /// Forget this thread's entries, so a test observes the shared cache.
    #[cfg(test)]
    pub(in crate::font) fn clear() {
        SLOTS_BY_HASH.with(|slots| slots.borrow_mut().clear());
    }
}

/// Each script starts a tree of language subtags. Walking it visits each
/// subtag at most once, even for a long tag with many hyphens. Keep nodes in
/// a flat arena so dropping caller-supplied tags does not recurse.
#[derive(Default)]
pub(super) struct Fallbacks {
    scripts: HashMap<[u8; 4], usize>,
    families: Vec<Option<Box<[String]>>>,
    // Only branches have child maps. The outer key is an internal index,
    // whereas each inner map hashes caller-supplied subtags.
    children: crate::hashing::FastMap<usize, HashMap<Box<str>, usize>>,
}

impl Fallbacks {
    fn set(&mut self, script: [u8; 4], language: Option<&str>, families: Vec<String>) {
        let mut new_prefix = || {
            self.families.push(None);
            self.families.len() - 1
        };
        #[cfg(test)]
        matching_tests::record_fallback_probe();
        let mut at = *self.scripts.entry(script).or_insert_with(&mut new_prefix);
        if let Some(language) = language {
            for subtag in language.split('-') {
                #[cfg(test)]
                matching_tests::record_fallback_probe();
                let children = self.children.entry(at).or_default();
                at = if let Some(&next) = children.get(subtag) {
                    next
                } else {
                    let next = new_prefix();
                    children.insert(subtag.into(), next);
                    next
                };
            }
        } else if let Some(&empty) = self.children.get(&at).and_then(|map| map.get("")) {
            // An empty tag ties with the default. The newer default wins
            // every such tie, but longer tags beginning with '-' still apply.
            self.families[empty] = None;
        }
        self.families[at] = Some(families.into_boxed_slice());
    }

    fn get(&self, query: &FontQuery) -> Option<&[String]> {
        #[cfg(test)]
        matching_tests::record_fallback_probe();
        let mut at = *self.scripts.get(&query.script)?;
        let mut best = self.families[at].as_deref();
        if let Some(language) = &query.language {
            for subtag in language.split('-') {
                #[cfg(test)]
                matching_tests::record_fallback_probe();
                let Some(&next) = self.children.get(&at).and_then(|map| map.get(subtag)) else {
                    break;
                };
                at = next;
                best = self.families[at].as_deref().or(best);
            }
        }
        best
    }
}

struct Candidate {
    id: FontId,
    /// Explicit registration order, or in-memory catalog source/face identity.
    /// File sources use their paths below, never lazy SourceId/slot order.
    order_key: (u64, u32),
    data: FontData,
    descriptor: super::RegisteredDescriptor,
    info: FontInfo,
    color: bool,
}

impl Candidate {
    fn order_cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (&self.info.source().kind, &other.info.source().kind) {
            (SourceKind::Path(a), SourceKind::Path(b)) => b
                .cmp(a)
                .then_with(|| other.info.index().cmp(&self.info.index())),
            // Caller-supplied memory sources take precedence over files at
            // equal CSS rank. Their order is fixed when registered.
            (SourceKind::Memory(_), SourceKind::Path(_)) => Ordering::Less,
            (SourceKind::Path(_), SourceKind::Memory(_)) => Ordering::Greater,
            (SourceKind::Memory(_), SourceKind::Memory(_)) => other.order_key.cmp(&self.order_key),
        }
    }
}

pub(super) fn face_info(data: &FontData) -> Option<FontInfo> {
    #[cfg(test)]
    matching_tests::record_info_read();
    FontInfo::from_source(
        SourceInfo::new(SourceId::new(), SourceKind::Memory(data.data.clone())),
        data.index,
    )
}

impl FontCollection {
    pub(super) fn root(&self) -> &Self {
        self.layer.parent.as_ref().unwrap_or(self)
    }

    /// Sets a deterministic generic family list in the shared layer. Applies
    /// to existing document collections and invalidates their cached matches.
    /// Increments the shared [`Self::generation`], including when called
    /// through a document layer; that document's own counter stays unchanged.
    /// Observe [`Self::generations`] for reuse involving both layers.
    pub fn set_generic_families(&self, generic: GenericFamily, families: Vec<String>) {
        let root = self.root();
        root.state().generics.insert(generic, families);
        root.layer
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Sets fallback families for a script and optional language. The longest
    /// matching language prefix wins (e.g. ja matches ja-JP). None is default.
    /// Increments the shared [`Self::generation`], including when called
    /// through a document layer; that document's own counter stays unchanged.
    /// Observe [`Self::generations`] for reuse involving both layers.
    pub fn set_fallback_families(
        &self,
        script: [u8; 4],
        mut language: Option<String>,
        families: Vec<String>,
    ) {
        let root = self.root();
        if let Some(tag) = &mut language {
            tag.make_ascii_lowercase();
        }
        let mut state = root.state();
        state.fallbacks.set(script, language.as_deref(), families);
        root.layer
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Matches the entire caller-supplied grapheme, never a partial face.
    /// Nominal cmap checks ignore default-ignorable code points; shaping
    /// resolves sequence substitutions in the selected face. Cmap coverage does
    /// not guarantee a composed emoji: unsupported sequences can retain visible
    /// component glyphs from that face. Matching does not rescan candidates based
    /// on glyph count (valid representations may have multiple glyphs).
    /// `None` means no eligible face covers the entire nominal grapheme.
    pub fn match_cluster(&self, query: &FontQuery, cluster: &str) -> Option<FontMatch> {
        if cluster.is_empty() {
            return None;
        }
        self.cached_match(query, cluster)
    }

    /// Select the first available CSS face (CSS Fonts 4 §5.1): the first
    /// face in the family list whose `unicode-range` does not exclude U+0020,
    /// whether or not it has a glyph for it. Registered faces carry the
    /// range; platform faces cover everything. Without such a face, the face
    /// that U+0020 itself falls back to stands in for the UA default font.
    pub(crate) fn match_primary(&self, query: &FontQuery) -> Option<FontMatch> {
        let query = query.clone().normalized();
        let matched = |cluster| {
            self.cached_match_normalized(&query, query.script, &mut FontCluster::new(cluster))
        };
        let first = matched("");
        // Usual case: the first face in the list already covers U+0020.
        let space = matched(" ");
        if first.as_ref().map(|found| found.id) == space.as_ref().map(|found| found.id) {
            return first.map(std::sync::Arc::unwrap_or_clone);
        }
        query
            .families
            .iter()
            .find_map(|family| match family {
                FontFamily::Named(name) => self.primary_named_match(name, &query),
                FontFamily::Generic(generic) => self
                    .generic_names(*generic)
                    .into_iter()
                    .find_map(|name| self.primary_named_match(&name, &query)),
            })
            .or_else(|| space.or(first).map(std::sync::Arc::unwrap_or_clone))
    }

    /// [`Self::named_match`] for the first available font, in the same
    /// registered, platform, parent layer order.
    fn primary_named_match(&self, name: &str, query: &FontQuery) -> Option<FontMatch> {
        self.primary_registered_match(name, query)
            .or_else(|| {
                self.best_match(
                    self.native_candidates(name),
                    query,
                    &mut FontCluster::new(""),
                    true,
                )
            })
            .or_else(|| {
                self.layer
                    .parent
                    .as_ref()
                    .and_then(|parent| parent.primary_named_match(name, query))
            })
    }

    /// The registered face of `name` that the font style selects, or another
    /// equally ranked face whose `unicode-range` includes U+0020 when the
    /// selected one excludes it.
    fn primary_registered_match(&self, name: &str, query: &FontQuery) -> Option<FontMatch> {
        let selected = self.registered_match(Some(name), query, &mut FontCluster::new(""))?;
        let mut candidates = self.registered_candidates(Some(name));
        if candidates
            .iter()
            .find(|candidate| candidate.id == selected.id)?
            .descriptor
            .covers(' ')
        {
            return Some(selected);
        }
        // The family selects its style first; only faces of that rank form
        // the composite that U+0020 is looked up in.
        let best = candidates
            .iter()
            .map(|candidate| property_rank(query, candidate))
            .min_by(|a, b| a.partial_cmp(b).unwrap())?;
        candidates.retain(|candidate| {
            candidate.descriptor.covers(' ') && property_rank(query, candidate) == best
        });
        self.best_match(candidates, query, &mut FontCluster::new(""), true)
    }

    fn cached_match(&self, query: &FontQuery, cluster: &str) -> Option<FontMatch> {
        let query = query.clone().normalized();
        self.cached_match_normalized(&query, query.script, &mut FontCluster::new(cluster))
            .map(std::sync::Arc::unwrap_or_clone)
    }

    /// Like [`Self::match_cluster`] for a query that is already normalized
    /// (see `FontQuery::normalized`), with only the script overridden. A
    /// cache hit shares the immutable result without allocating; the query is
    /// cloned only on a miss. Public callers still receive owned variations.
    pub(crate) fn match_scripted(
        &self,
        base: &FontQuery,
        script: [u8; 4],
        cluster: &str,
    ) -> Option<std::sync::Arc<FontMatch>> {
        if cluster.is_empty() {
            return None;
        }
        self.cached_match_normalized(base, script, &mut FontCluster::new(cluster))
    }

    fn cached_match_normalized(
        &self,
        base: &FontQuery,
        script: [u8; 4],
        cluster: &mut FontCluster<'_>,
    ) -> Option<std::sync::Arc<FontMatch>> {
        self.script_matcher(base)(script, cluster)
    }

    // Only the normalized query is stable across graphemes. Read font
    // generations and verify complete cache keys on every lookup.
    pub(crate) fn script_matcher<'a>(
        &'a self,
        base: &'a FontQuery,
    ) -> impl FnMut([u8; 4], &mut FontCluster<'_>) -> Option<std::sync::Arc<FontMatch>> + 'a {
        let bytes = base.families.iter().fold(
            base.language.as_ref().map_or(0, String::len),
            |bytes, family| {
                bytes.saturating_add(match family {
                    FontFamily::Named(name) => name.len(),
                    _ => 0,
                })
            },
        );
        let limit = if self.layer.match_cache_entries > 0 && base.families.len() <= 128 {
            MAX_CACHE_KEY_BYTES.checked_sub(bytes)
        } else {
            None
        };
        // A disabled cache or oversized cluster must not trigger hashing.
        let mut prefix = None;
        move |script, cluster| {
            let text = cluster.as_str();
            let hashes = limit.filter(|max| text.len() <= *max).map(|_| {
                finish_key(
                    prefix.get_or_insert_with(|| query_hash(base)).clone(),
                    script,
                    text,
                )
            });
            self.match_with_key(base, script, cluster, hashes)
        }
    }

    fn match_with_key(
        &self,
        base: &FontQuery,
        script: [u8; 4],
        cluster: &mut FontCluster<'_>,
        hashes: Option<KeyHashes>,
    ) -> Option<std::sync::Arc<FontMatch>> {
        let generations = self.generations();
        let cap = self.layer.match_cache_entries;
        let layer = self.layer.id;
        if let Some(KeyHashes { entry: hash, .. }) = hashes {
            if let Some(result) = thread_cache::get(
                cap,
                layer,
                generations,
                hash,
                base,
                script,
                cluster.as_str(),
            ) {
                return result;
            }
            let shared =
                self.caches()
                    .matches
                    .get(generations, hash, base, script, cluster.as_str());
            if let Some(entry) = shared {
                return thread_cache::insert(cap, layer, generations, entry);
            }
        }
        let query = FontQuery {
            script,
            ..base.clone()
        };
        let result = self.find_cluster(&query, cluster).map(std::sync::Arc::new);
        if let Some(hashes) = hashes {
            let entry = self.write_caches().matches.insert(
                cap,
                generations,
                query,
                cluster.as_str(),
                hashes,
                result.clone(),
            );
            return thread_cache::insert(cap, layer, generations, entry);
        }
        result
    }

    fn find_cluster(&self, query: &FontQuery, cluster: &mut FontCluster<'_>) -> Option<FontMatch> {
        for family in &query.families {
            let found = match family {
                FontFamily::Named(name) => self.named_match(name, query, cluster),
                FontFamily::Generic(generic) => self
                    .generic_names(*generic)
                    .into_iter()
                    .find_map(|name| self.named_match(&name, query, cluster)),
            };
            if let Some(found) = found {
                return Some(found);
            }
        }
        let fallback_names = {
            let mut state = self.root().state();
            self.root().ensure_system(&mut state);
            if let Some(families) = state.fallbacks.get(query) {
                families.to_vec()
            } else {
                let lang = query
                    .language
                    .as_ref()
                    .and_then(|s| fontique::Language::parse(s).ok());
                let key = fontique::FallbackKey::new(
                    fontique::Script::from_bytes(query.script),
                    lang.as_ref(),
                );
                let ids: Vec<_> = state.native.fallback_families(key).collect();
                ids.into_iter()
                    .filter_map(|id| state.native.family_name(id).map(str::to_owned))
                    .collect()
            }
        };
        for name in fallback_names {
            if let Some(found) = self.named_match(&name, query, cluster) {
                return Some(found);
            }
        }
        // Last resort is deterministic registration order, still whole-cluster.
        self.registered_match(None, query, cluster).or_else(|| {
            self.layer
                .parent
                .as_ref()
                .and_then(|parent| parent.registered_match(None, query, cluster))
        })
    }

    fn named_match(
        &self,
        name: &str,
        query: &FontQuery,
        cluster: &mut FontCluster<'_>,
    ) -> Option<FontMatch> {
        self.registered_match(Some(name), query, cluster)
            .or_else(|| self.best_match(self.native_candidates(name), query, cluster, true))
            .or_else(|| {
                self.layer
                    .parent
                    .as_ref()
                    .and_then(|p| p.named_match(name, query, cluster))
            })
    }

    fn generic_names(&self, generic: GenericFamily) -> Vec<String> {
        let root = self.root();
        let mut state = root.state();
        if let Some(names) = state.generics.get(&generic) {
            return names.clone();
        }
        root.ensure_system(&mut state);
        let native = match generic {
            GenericFamily::Serif => fontique::GenericFamily::Serif,
            GenericFamily::SansSerif => fontique::GenericFamily::SansSerif,
            GenericFamily::Monospace => fontique::GenericFamily::Monospace,
            GenericFamily::Cursive => fontique::GenericFamily::Cursive,
            GenericFamily::Fantasy => fontique::GenericFamily::Fantasy,
            GenericFamily::SystemUi => fontique::GenericFamily::SystemUi,
        };
        let ids: Vec<_> = state.native.generic_families(native).collect();
        ids.into_iter()
            .filter_map(|id| state.native.family_name(id).map(str::to_owned))
            .collect()
    }

    pub(super) fn ensure_system(&self, state: &mut LayerState) {
        if state.options.system_fonts && self.layer.parent.is_none() && !state.system_loaded {
            state.native.load_system_fonts();
            state.system_loaded = true;
        }
    }

    fn registered_candidates(&self, name: Option<&str>) -> Vec<Candidate> {
        let state = self.state();
        let mut candidates = Vec::new();
        if let Some(name) = name {
            let family_key = name.to_ascii_lowercase();
            let Some(indices) = state.family_faces.get(&family_key) else {
                return candidates;
            };
            candidates.reserve(indices.len());
            for index in indices.iter() {
                if let Some(candidate) =
                    registered_candidate(&state, self.layer.id, index, Some(name))
                {
                    candidates.push(candidate);
                }
            }
        } else {
            candidates.reserve(state.faces.len());
            for index in 0..state.faces.len() {
                if let Some(candidate) = registered_candidate(&state, self.layer.id, index, None) {
                    candidates.push(candidate);
                }
            }
        }
        candidates
    }

    fn registered_match(
        &self,
        name: Option<&str>,
        query: &FontQuery,
        cluster: &mut FontCluster<'_>,
    ) -> Option<FontMatch> {
        let cap = self.layer.match_cache_entries.min(prepared::MAX_ENTRIES);
        if cap == 0 {
            return self.best_match(
                self.registered_candidates(name),
                query,
                cluster,
                name.is_some(),
            );
        }
        let generations = self.generations();
        let cached = self.caches().prepared.get(generations, name, query);
        let candidates = if let Some(candidates) = cached {
            candidates
        } else {
            // Drop obsolete payloads even when this particular key is too big
            // to retain. No cache guard may be held while accessing the catalog.
            self.write_caches().prepared.sync_generations(generations);
            let candidates = self.registered_candidates(name);
            if !prepared::Candidates::can_retain(&candidates, name) {
                return self.best_match(candidates, query, cluster, name.is_some());
            }
            let candidates =
                std::sync::Arc::new(prepared::Candidates::new(candidates, query, name.is_some()));
            let mut caches = self.write_caches();
            if self.generations() == generations {
                caches
                    .prepared
                    .insert(cap, generations, name, query, candidates.clone());
            }
            candidates
        };
        candidates
            .best(cluster, query.presentation)
            .map(|selected| self.selected_match(selected, query))
    }

    fn native_candidates(&self, name: &str) -> Vec<Candidate> {
        let mut state = self.state();
        self.ensure_system(&mut state);
        let Some(family) = state.native.family_by_name(name) else {
            return vec![];
        };
        let mut result = Vec::new();
        for info in family.fonts() {
            let Some(blob) = state
                .retained_sources
                .get(&info.source().id())
                .cloned()
                .or_else(|| info.load(Some(&mut state.source_cache)))
            else {
                continue;
            };
            let data = FontData::new(blob, info.index());
            #[cfg(test)]
            matching_tests::record_native_face_id_lookup();
            let index = state
                .face_slots
                .get(&(data.data.id(), data.index))
                .copied()
                .unwrap_or(usize::MAX);
            result.push(Candidate {
                order_key: (info.source().id().to_u64(), info.index()),
                id: FontId {
                    layer: self.layer.id,
                    index: if index == usize::MAX {
                        u32::MAX
                    } else {
                        index as u32
                    },
                },
                descriptor: intrinsic_descriptor(info, name.into()),
                data,
                info: info.clone(),
                color: false,
            });
        }
        let age = state.options.source_cache_max_age;
        state.source_cache.prune(age, true);
        result
    }

    fn best_match(
        &self,
        mut candidates: Vec<Candidate>,
        query: &FontQuery,
        cluster: &mut FontCluster<'_>,
        select_style: bool,
    ) -> Option<FontMatch> {
        // Platform metadata may precede the current source bytes. Validate
        // it independently before ranking descriptors or clamping axes.
        candidates.retain(|candidate| {
            candidate.info.axes().iter().all(|axis| {
                axis.min.is_finite()
                    && axis.default.is_finite()
                    && axis.max.is_finite()
                    && axis.min <= axis.default
                    && axis.default <= axis.max
            })
        });
        let property_rank = |c: &Candidate| property_rank(query, c);
        if select_style {
            let best = candidates
                .iter()
                .map(&property_rank)
                .min_by(|a, b| a.partial_cmp(b).unwrap())?;
            // A family selects its style before testing character coverage.
            // Equal-ranked faces can still form a unicode-range composite.
            candidates.retain(|c| property_rank(c) == best);
        }
        let color = cluster.prefer_color(query.presentation);
        candidates.retain_mut(|candidate| {
            #[cfg(test)]
            crate::font::record_metric_font_ref_open();
            #[cfg(test)]
            matching_tests::record_font_read();
            let Ok(font) = FontRef::from_index(candidate.data.data.as_ref(), candidate.data.index)
            else {
                return false;
            };
            if !cluster.covers(candidate, &font) {
                return false;
            }
            candidate.color = is_color(&font);
            true
        });
        let mut selected = best_candidate(candidates, query, color)?;
        if selected.id.index == u32::MAX {
            let mut state = self.state();
            let source = selected.info.source().id();
            if let Some(blob) = state.retained_sources.get(&source) {
                selected.data.data = blob.clone();
            }
            // Another matcher may have materialized this face since candidate collection.
            #[cfg(test)]
            matching_tests::record_native_face_id_lookup();
            let index = if let Some(index) = state
                .face_slots
                .get(&(selected.data.data.id(), selected.data.index))
                .copied()
            {
                index
            } else {
                let limits = &self.layer.limits;
                check::check_font(selected.data.data.as_ref(), limits).ok()?;
                let admission = state
                    .admit(1, BlobCharge::Shared(&selected.data.data), limits)
                    .ok()?;
                let index = admission.first;
                // A materialized platform face uses the same cumulative
                // layer budgets as an explicitly registered face.
                u32::try_from(index).ok().filter(|&id| id != u32::MAX)?;
                let local_names = state
                    .local_names
                    .prepare_registration(
                        &state,
                        &selected.data.data,
                        selected.data.index,
                        1,
                        limits,
                    )
                    .ok()?;
                // Match future queries against the retained blob, even if a
                // platform source changed after its family metadata was read.
                state.commit(
                    admission,
                    [(selected.data.clone(), face_info(&selected.data), None)],
                    true,
                    true,
                );
                if let Some(prepared) = local_names {
                    let LayerState {
                        local_names,
                        face_infos,
                        ..
                    } = &mut *state;
                    local_names.commit_registration(prepared, &face_infos[index..]);
                }
                index
            };
            state
                .retained_sources
                .insert(source, selected.data.data.clone());
            selected.id.index = index as u32;
            selected.id.layer = self.layer.id;
        }
        Some(self.selected_match(&selected, query))
    }

    fn selected_match(&self, selected: &Candidate, query: &FontQuery) -> FontMatch {
        let info = &selected.info;
        let synthesis = info.synthesis(
            fontique::FontWidth::from_percentage(query.width),
            native_style(query.style),
            fontique::FontWeight::new(query.weight),
        );
        let mut variations: Vec<_> = synthesis
            .variation_settings()
            .iter()
            .map(|(tag, value)| FontVariation {
                tag: tag.to_be_bytes(),
                value: *value,
            })
            .collect();
        // Emit property axes even when the intrinsic default equals the
        // request: a CSS descriptor may clamp that request to another value.
        let axis_style = if self.has_face_descriptor(selected.id) {
            selected.descriptor.style
        } else {
            query.style
        };
        for axis in info.axes() {
            let tag = axis.tag.to_be_bytes();
            let property = match &tag {
                b"wght" => Some(
                    query
                        .weight
                        .clamp(selected.descriptor.weight.0, selected.descriptor.weight.1),
                ),
                b"wdth" => Some(
                    query
                        .width
                        .clamp(selected.descriptor.width.0, selected.descriptor.width.1),
                ),
                b"slnt" => Some(match axis_style {
                    FontStyle::Normal => 0.,
                    FontStyle::Italic if info.has_italic_axis() => 0.,
                    FontStyle::Italic => -14.,
                    FontStyle::Oblique(angle) => -angle,
                }),
                b"ital" => Some(if axis_style == FontStyle::Italic {
                    1.
                } else {
                    0.
                }),
                _ => None,
            };
            if let Some(value) = property {
                variations.retain(|v| v.tag != tag);
                variations.push(FontVariation { tag, value });
            }
        }
        for var in &mut variations {
            if let Some(axis) = info
                .axes()
                .iter()
                .find(|axis| axis.tag.to_be_bytes() == var.tag)
            {
                var.value = var.value.clamp(axis.min, axis.max);
            }
        }
        let embolden = query.synthesis.weight
            && !info.has_weight_axis()
            && query.weight > selected.descriptor.weight.1;
        let skew = if query.synthesis.style
            && selected.descriptor.style == FontStyle::Normal
            && !info.has_slant_axis()
            && !info.has_italic_axis()
        {
            match query.style {
                FontStyle::Normal => None,
                FontStyle::Italic => Some(14.),
                FontStyle::Oblique(a) => Some(a),
            }
        } else {
            None
        };
        FontMatch {
            id: selected.id,
            variations,
            embolden,
            skew,
        }
    }
}

fn finite(value: f32, default: f32) -> f32 {
    if value.is_finite() { value } else { default }
}
fn native_style(style: FontStyle) -> fontique::FontStyle {
    match style {
        FontStyle::Normal => fontique::FontStyle::Normal,
        FontStyle::Italic => fontique::FontStyle::Italic,
        FontStyle::Oblique(a) => fontique::FontStyle::Oblique(Some(a)),
    }
}
fn registered_candidate(
    state: &LayerState,
    layer_id: u32,
    index: usize,
    name: Option<&str>,
) -> Option<Candidate> {
    #[cfg(test)]
    matching_tests::record_registered_face_visit();
    // Platform fallback is selected through the catalog's script families.
    // Prior queries must not add new last-resort faces.
    if state.native_faces.contains(&index) {
        return None;
    }
    let data = state.faces.get(index)?;
    let descriptor = match state.descriptors.get(index)?.as_ref() {
        Some(desc) if name.is_none_or(|name| desc.family.eq_ignore_ascii_case(name)) => {
            desc.clone()
        }
        Some(_) => return None,
        None if name.is_none() => {
            let info = state.face_infos.get(index)?.as_ref()?;
            intrinsic_descriptor(info, String::new())
        }
        None => return None, // Named intrinsic families come from fontique.
    };
    let info = state.face_infos.get(index)?.as_ref()?.clone();
    Some(Candidate {
        order_key: (index as u64, 0),
        id: FontId {
            layer: layer_id,
            index: index as u32,
        },
        data: data.clone(),
        descriptor,
        info,
        color: false,
    })
}

fn intrinsic_descriptor(info: &FontInfo, family: String) -> super::RegisteredDescriptor {
    let weight = info.weight().value();
    let width = info.width().percentage();
    let mut descriptor = FontFaceDescriptor {
        family,
        weight: (weight, weight),
        width: (width, width),
        style: match info.style() {
            fontique::FontStyle::Normal => FontStyle::Normal,
            fontique::FontStyle::Italic => FontStyle::Italic,
            fontique::FontStyle::Oblique(a) => FontStyle::Oblique(a.unwrap_or(14.)),
        },
        unicode_ranges: vec![],
        ..FontFaceDescriptor::default()
    };
    for axis in info.axes() {
        match &axis.tag.to_be_bytes() {
            b"wght" => descriptor.weight = (axis.min, axis.max),
            b"wdth" => descriptor.width = (axis.min, axis.max),
            _ => {}
        }
    }
    super::RegisteredDescriptor::new(descriptor)
}
fn cluster_chars(cluster: &str) -> impl DoubleEndedIterator<Item = char> {
    let chars = cluster.chars();
    #[cfg(test)]
    let chars = chars.inspect(|_| work_tests::record_scalar(cluster.len()));
    chars
}

fn covers(candidate: &Candidate, font: &FontRef<'_>, cluster: &str) -> bool {
    covers_chars(
        candidate,
        font,
        cluster_chars(cluster).filter(|&ch| !ignored(ch)),
        cluster.len(),
    )
}

fn covers_chars(
    candidate: &Candidate,
    font: &FontRef<'_>,
    mut chars: impl Iterator<Item = char>,
    _cluster_bytes: usize,
) -> bool {
    let map = font.charmap();
    chars.all(|ch| {
        candidate.descriptor.covers(ch) && {
            #[cfg(test)]
            work_tests::record_cmap(_cluster_bytes);
            map.map(ch).is_some_and(|id| id.to_u32() != 0)
        }
    })
}
fn is_color(font: &FontRef<'_>) -> bool {
    [*b"COLR", *b"CBDT", *b"sbix", *b"SVG "]
        .iter()
        .any(|tag| font.table_data(skrifa::raw::types::Tag::new(tag)).is_some())
}
fn prefer_color(presentation: FontPresentation, cluster: &str) -> bool {
    match presentation {
        FontPresentation::Emoji => true,
        FontPresentation::Text => false,
        FontPresentation::Auto => {
            if let Some(selector) = cluster_chars(cluster)
                .rev()
                .find(|&c| c == '\u{fe0e}' || c == '\u{fe0f}')
            {
                return selector == '\u{fe0f}';
            }
            cluster_chars(cluster).any(|ch|icu_properties::CodePointSetData::new::<icu_properties::props::EmojiPresentation>().contains(ch))
        }
    }
}
/// One candidate's CSS Fonts 4 §5.2 rank: color presentation first, then the
/// width, style, and weight pivots.
type MatchRank = (u8, (u8, f32), (u8, f32), (u8, f32));
fn match_rank(candidate: &Candidate, query: &FontQuery, color: bool) -> MatchRank {
    #[cfg(test)]
    matching_tests::record_rank();
    (
        u8::from(candidate.color != color),
        range_rank(query.width, candidate.descriptor.width, 100.),
        style_rank(query.style, candidate.descriptor.style),
        weight_rank(query.weight, candidate.descriptor.weight),
    )
}
/// Selects the head that a stable sort of the survivors produced, without
/// ordering them: the sort's scratch buffer and its discarded comparison
/// results are pure overhead when only the head is used. Equal ranks keep the
/// earlier candidate, as the stable sort did.
fn best_candidate(
    mut candidates: Vec<Candidate>,
    query: &FontQuery,
    color: bool,
) -> Option<Candidate> {
    let mut best = 0;
    let mut best_rank = match_rank(candidates.first()?, query, color);
    // Scan by index: a candidate is large, and replacing the running best must
    // not copy one per improvement.
    for (index, candidate) in candidates.iter().enumerate().skip(1) {
        let rank = match_rank(candidate, query, color);
        let better = rank
            .partial_cmp(&best_rank)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| candidate.order_cmp(&candidates[best]))
            == std::cmp::Ordering::Less;
        if better {
            best = index;
            best_rank = rank;
        }
    }
    // The unselected candidates drop in an unspecified order either way.
    Some(candidates.swap_remove(best))
}
// CSS Fonts search direction around a pivot (width=100%; weight special below).
/// A face's CSS font matching rank for `query`'s width, style and weight.
fn property_rank(query: &FontQuery, c: &Candidate) -> ((u8, f32), (u8, f32), (u8, f32)) {
    (
        range_rank(query.width, c.descriptor.width, 100.),
        style_rank(query.style, c.descriptor.style),
        weight_rank(query.weight, c.descriptor.weight),
    )
}

fn range_rank(requested: f32, (min, max): (f32, f32), pivot: f32) -> (u8, f32) {
    if (min..=max).contains(&requested) {
        return (0, 0.);
    }
    if requested <= pivot {
        if max < requested {
            (1, requested - max)
        } else {
            (2, min - requested)
        }
    } else if min > requested {
        (1, min - requested)
    } else {
        (2, requested - max)
    }
}
fn weight_rank(requested: f32, range: (f32, f32)) -> (u8, f32) {
    let (min, max) = range;
    if (min..=max).contains(&requested) {
        return (0, 0.);
    }
    if (400. ..=500.).contains(&requested) {
        if min > requested && min <= 500. {
            (1, min - requested)
        } else if max < requested {
            (2, requested - max)
        } else {
            (3, min - requested)
        }
    } else {
        range_rank(requested, range, 400.)
    }
}
// CSS Fonts 4 §5.2: directional search, with the 11-degree threshold.
fn style_rank(requested: FontStyle, available: FontStyle) -> (u8, f32) {
    match requested {
        FontStyle::Normal => match available {
            FontStyle::Normal => (0, 0.),
            FontStyle::Oblique(a) if a >= 0. => (1, a),
            FontStyle::Italic => (2, 0.),
            FontStyle::Oblique(a) => (3, -a),
        },
        FontStyle::Italic => match available {
            FontStyle::Italic => (0, 0.),
            FontStyle::Oblique(a) if a >= 11. => (1, a - 11.),
            FontStyle::Oblique(a) if a > 0. => (2, 11. - a),
            FontStyle::Normal => (3, 0.),
            FontStyle::Oblique(a) => (4, -a),
        },
        FontStyle::Oblique(angle) => match available {
            FontStyle::Oblique(candidate) if candidate == angle => (0, 0.),
            FontStyle::Oblique(candidate) => {
                let sign = if angle < 0. { -1. } else { 1. };
                let a = angle * sign;
                let b = candidate * sign;
                if b > 0. {
                    let preferred = if a >= 11. { b >= a } else { b <= a };
                    (if preferred { 1 } else { 2 }, (a - b).abs())
                } else {
                    (4, -b)
                }
            }
            FontStyle::Italic => (3, 0.),
            FontStyle::Normal => (5, 0.),
        },
    }
}

#[cfg(test)]
mod matching_tests;

#[cfg(test)]
mod selection_tests;

#[cfg(test)]
mod retention_tests;

#[cfg(test)]
mod work_tests;

#[cfg(test)]
mod eviction_tests;
