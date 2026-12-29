//! Font collections, document-local CSS faces, cluster matching and metrics.
//!
//! See the [integration guide] for font registration limits, fallback
//! behavior when fonts are unavailable, font updates and paragraph reuse.
//!
//! [integration guide]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/integration.md
//!
//! System enumeration is lazy; a bundled-only application can disable it:
//! ```
//! use shodo::font::{FontCollection, FontOptions, FontQuery};
//! use shodo::limits::Limits;
//! let shared = FontCollection::with_options(&Limits::default(), FontOptions {
//!     system_fonts: false, ..Default::default()
//! });
//! let document = FontCollection::for_document(&shared, &Limits::default());
//! assert!(document.is_bundled_only());
//! // Without a zero glyph, CSS defines ch as half an em.
//! assert_eq!(document.resolve_ch(&FontQuery::default(), 16.0).advance, 8.0);
//! ```
//!
//! Register CSS sources without changing the caller's family list:
//! ```no_run
//! use shodo::font::{FontCollection, FontFaceDescriptor, FontSource, FontQuery};
//! use shodo::limits::Limits;
//! use shodo::style::FontFamily;
//! # fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let shared = FontCollection::new(&Limits::default());
//! let document = FontCollection::for_document(&shared, &Limits::default());
//! let face = document.register_sources(FontFaceDescriptor {
//!     family: "Document Font".into(), weight: (300.0, 700.0), ..Default::default()
//! }, vec![FontSource::Local("Installed Font-Regular".into()),
//!         FontSource::Data(std::fs::read("web-font.woff2")?, 0)])?;
//! let query = FontQuery { families: vec![FontFamily::Named("Document Font".into())],
//!     weight: 600.0, ..Default::default() };
//! if let Some(selected) = document.match_cluster(&query, "水") {
//!     let data = document.font_data(selected.id).unwrap();
//!     let metrics = document.metrics(selected.id, 16.0);
//!     let shaper = document.shaper_data(selected.id).unwrap();
//! }
//! # let _ = face;
//! # Ok(()) }
//! ```

mod ch;
mod check;
mod color;
mod descriptor;
mod eviction;
mod matching;
mod metrics;
pub(crate) mod outline;
mod shapers;
mod source;
mod web_font;
pub use web_font::decode_web_font;
mod structure;
pub use ch::ChLength;
pub use color::ColorGlyphFormats;
pub use descriptor::FontFaceDescriptor;
use descriptor::RegisteredDescriptor;
pub(crate) use matching::FontCluster;
pub use matching::{FontMatch, FontPresentation, FontQuery};
pub use metrics::{FontUnit, VerticalFontMetrics};
pub use skrifa::instance::NormalizedCoord;
pub use source::FontSource;
pub(crate) mod sfnt;

pub(crate) use check::Expansion;
pub use check::FontError;

use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use peniko::{Blob, FontData};
use skrifa::MetadataProvider;

use crate::limits::{LimitKind, Limits};

#[cfg(test)]
std::thread_local! {
    pub(crate) static FONT_DATA_ACQUISITIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static METRIC_FONT_REF_OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn record_metric_font_ref_open() {
    METRIC_FONT_REF_OPENS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
pub(crate) fn reset_metric_font_ref_opens() {
    METRIC_FONT_REF_OPENS.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn metric_font_ref_opens() -> usize {
    METRIC_FONT_REF_OPENS.with(std::cell::Cell::get)
}

#[cfg(test)]
std::thread_local! { pub(crate) static SHAPER_SEARCH_COMPARISONS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)}; }

static NEXT_LAYER_ID: AtomicU32 = AtomicU32::new(0);

// `try_update` requires Rust 1.95; retain the alias for our Rust 1.89 MSRV.
#[allow(deprecated)]
fn allocate_layer_id(counter: &AtomicU32) -> Option<u32> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
}

/// An observer for invalidating renderer atlas entries after a layer dies.
/// It never keeps a document or its font blobs alive.
#[derive(Clone, Debug)]
pub struct WeakFontLayer {
    id: u32,
    layer: std::sync::Weak<Layer>,
}
impl WeakFontLayer {
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn is_alive(&self) -> bool {
        self.layer.strong_count() != 0
    }
}

/// Immutable sfnt or collection storage shared across registrations.
/// Cloning shares the allocation, while each registration validates and
/// charges the complete file independently. Owned vectors discard spare
/// capacity. Shared vectors retain it and charge it to the layer budget.
/// File validation always uses the actual content length.
#[derive(Clone)]
pub struct SharedFontBytes {
    data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    retained_bytes: u64,
}

impl From<Vec<u8>> for SharedFontBytes {
    fn from(data: Vec<u8>) -> Self {
        Self {
            retained_bytes: data.len() as u64,
            data: Arc::new(data.into_boxed_slice()),
        }
    }
}

impl From<Arc<Vec<u8>>> for SharedFontBytes {
    fn from(data: Arc<Vec<u8>>) -> Self {
        Self {
            retained_bytes: data.capacity() as u64,
            data,
        }
    }
}

impl From<Arc<[u8]>> for SharedFontBytes {
    fn from(data: Arc<[u8]>) -> Self {
        Self {
            retained_bytes: data.len() as u64,
            data: Arc::new(data),
        }
    }
}

impl AsRef<[u8]> for SharedFontBytes {
    fn as_ref(&self) -> &[u8] {
        self.data.as_ref().as_ref()
    }
}

impl std::fmt::Debug for SharedFontBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedFontBytes")
            .field("len", &self.as_ref().len())
            .finish()
    }
}

/// Identifies a face: the layer it was registered in and its index there.
/// Stable for the lifetime of the layer; layer ids are never reused.
/// Resolve it to font bytes with [`FontCollection::font_data`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontId {
    layer: u32,
    index: u32,
}

impl FontId {
    pub fn layer(self) -> u32 {
        self.layer
    }

    pub fn index(self) -> u32 {
        self.index
    }
}

/// Font metrics in px for a given size. `descent` and `underline_offset`
/// are measured downward from the baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    /// Positive displacement below the alphabetic baseline.
    pub subscript_offset: f32,
    /// Positive displacement above the alphabetic baseline.
    pub superscript_offset: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strikeout_offset: f32,
    pub strikeout_thickness: f32,
}

/// Platform access and bounded cache policy. Tests and applications using
/// bundled fonts can disable all system enumeration.
#[derive(Clone, Debug)]
pub struct FontOptions {
    pub system_fonts: bool,
    /// Maximum cached cluster queries. Also bounds a smaller registered-candidate
    /// cache (up to 16 entries, 256 candidates and 64 KiB of owned storage).
    /// Zero disables both matching caches.
    pub match_cache_entries: usize,
    /// Source cache age in calls to `prune`, including failed file loads.
    pub source_cache_max_age: u64,
    /// Round the ascent, descent and line gap of every face to whole pixels,
    /// as Blink does for a font's primary metrics. Line boxes, baselines and
    /// [`FontCollection::metrics`] then report whole-pixel values, so a caller
    /// that compares against Chromium's layout gets the same baseline
    /// positions. Off by default: metrics keep the font's exact values.
    /// Document layers inherit this setting from their shared root.
    pub whole_pixel_metrics: bool,
}
impl Default for FontOptions {
    fn default() -> Self {
        Self {
            system_fonts: cfg!(feature = "system-fonts"),
            match_cache_entries: 256,
            source_cache_max_age: 8,
            whole_pixel_metrics: false,
        }
    }
}

struct Layer {
    id: u32,
    limits: Limits,
    generation: AtomicU64,
    state: Mutex<LayerState>,
    match_cache_entries: usize,
    whole_pixel_metrics: bool,
    caches: RwLock<LayerCaches>,
    outline_bounds: Mutex<outline::Cache>,
    parent: Option<FontCollection>,
}

struct LayerState {
    faces: Vec<FontData>,
    expansion: Vec<Expansion>,
    /// Explicit descriptor faces grouped by CSS's ASCII-insensitive family key.
    family_faces: std::collections::HashMap<String, FamilyFaceIndices>,
    /// First stable slot for each exact blob/face identity.
    face_slots: std::collections::HashMap<(u64, u32), usize>,
    /// Slots loaded from the platform catalog, rather than supplied by callers.
    native_faces: std::collections::HashSet<usize>,
    face_infos: Vec<Option<fontique::FontInfo>>,
    /// Caller-registered blob bytes; native-only retention is exempt.
    blob_bytes: u64,
    descriptors: Vec<Option<RegisteredDescriptor>>,
    descriptor_bytes: u64,
    native: fontique::Collection,
    source_cache: fontique::SourceCache,
    retained_sources: std::collections::HashMap<fontique::SourceId, Blob<u8>>,
    system_loaded: bool,
    local_names: source::LocalNames,
    options: FontOptions,
    generics: std::collections::HashMap<crate::style::GenericFamily, Vec<String>>,
    fallbacks: matching::Fallbacks,
}

struct FamilyFaceIndices {
    first: usize,
    rest: Vec<usize>,
}

impl FamilyFaceIndices {
    fn first(index: usize) -> Self {
        Self {
            first: index,
            rest: Vec::new(),
        }
    }

    fn push(&mut self, index: usize) {
        self.rest.push(index);
    }

    fn len(&self) -> usize {
        self.rest.len() + 1
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.first).chain(self.rest.iter().copied())
    }
}

/// Fresh registrations have a new blob identity; aliases and lazy platform
/// materialization can share bytes already retained by this layer.
enum BlobCharge<'a> {
    Fresh(u64),
    Shared(&'a Blob<u8>),
}

enum FaceStorage {
    Fresh(SharedFontBytes),
    Source(Blob<u8>, Option<fontique::SourceId>),
}

struct FaceAdmission {
    first: usize,
    blob_bytes: u64,
}

impl LayerState {
    /// Check the complete batch before changing any face or index state.
    fn admit(
        &self,
        count: u32,
        blob: BlobCharge<'_>,
        limits: &Limits,
    ) -> Result<FaceAdmission, FontError> {
        Limits::check(
            limits.max_faces_per_layer,
            LimitKind::FacesPerLayer,
            self.faces.len() as u64 + u64::from(count),
        )?;
        let additional = match blob {
            BlobCharge::Fresh(bytes) => bytes,
            BlobCharge::Shared(blob) => {
                if self.faces.iter().any(|face| face.data.id() == blob.id()) {
                    0
                } else {
                    blob.len() as u64
                }
            }
        };
        let blob_bytes = self.blob_bytes.saturating_add(additional);
        Limits::check(
            limits.max_layer_blob_bytes,
            LimitKind::LayerBlobBytes,
            blob_bytes,
        )?;
        Ok(FaceAdmission {
            first: self.faces.len(),
            blob_bytes,
        })
    }

    /// Publish only after font validation and all fallible preparations finish.
    /// Descriptor allowances are checked by the caller before admission.
    fn commit(
        &mut self,
        admission: FaceAdmission,
        faces: impl IntoIterator<
            Item = (
                FontData,
                Option<fontique::FontInfo>,
                Option<RegisteredDescriptor>,
            ),
        >,
        native_identity: bool,
        native_only: bool,
    ) {
        debug_assert_eq!(self.faces.len(), admission.first);
        for (data, info, descriptor) in faces {
            let index = self.faces.len();
            if let Some(descriptor) = &descriptor {
                self.descriptor_bytes = self.descriptor_bytes.saturating_add(descriptor.bytes());
            }
            self.face_infos.push(info);
            self.descriptors.push(descriptor);
            self.expansion.push(check::expansion(&data));
            self.faces.push(data);
            if native_only {
                self.native_faces.insert(index);
            }
            self.index_face(index, native_identity);
        }
        self.blob_bytes = admission.blob_bytes;
    }

    fn index_face(&mut self, index: usize, native_identity: bool) {
        let face = &self.faces[index];
        if native_identity {
            self.face_slots
                .entry((face.data.id(), face.index))
                .or_insert(index);
        }
        if let Some(descriptor) = &self.descriptors[index] {
            match self
                .family_faces
                .entry(descriptor.family.to_ascii_lowercase())
            {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().push(index)
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(FamilyFaceIndices::first(index));
                }
            }
        }
    }
}

// Platform catalog access is Send but need not be Sync. Keep it in the
// separate Mutex; cache hits share the dedicated RwLock and only touch atomic
// recency stamps. Never hold a cache guard while querying the catalog.
#[derive(Default)]
struct LayerCaches {
    matches: matching::MatchCache,
    prepared: matching::prepared::Cache,
    units: metrics::UnitCache,
    shapers: shapers::ShaperCache,
}

/// A layer of fonts. The shared layer (created with [`FontCollection::new`])
/// holds application fonts; document layers (created with
/// [`FontCollection::for_document`]) hold `@font-face` fonts and see the
/// shared layer, but not each other. Cheap to clone.
/// Cached matches, CSS units and shaping data can be read concurrently across
/// clones. Cache insertion and font catalog access remain synchronized.
#[derive(Clone)]
pub struct FontCollection {
    layer: Arc<Layer>,
}

impl fmt::Debug for FontCollection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FontCollection")
            .field("layer", &self.layer.id)
            .finish()
    }
}

impl FontCollection {
    /// Creates the shared layer. It contains a built-in stub face at index 0,
    /// so layout works without any system or bundled fonts.
    pub fn new(limits: &Limits) -> Self {
        Self::with_options(limits, FontOptions::default())
    }

    /// Creates a shared collection with explicit platform/cache policy.
    pub fn with_options(limits: &Limits, options: FontOptions) -> Self {
        let stub = FontData::new(Blob::from(sfnt::build_sfnt(&[])), 0);
        Self::with_faces(limits, vec![stub], None, options)
    }

    /// Whether automatic system-font discovery is disabled for this collection.
    ///
    /// Reports the configured [`FontOptions::system_fonts`] policy without
    /// triggering enumeration or font loading. Document layers inherit this
    /// policy from their shared root. A collection with discovery enabled
    /// returns `false` even before any system fonts have been loaded.
    ///
    /// This does not report font provenance: explicitly registered data or
    /// [`FontSource::Local`] sources may come from installed fonts. It also
    /// does not guarantee deterministic matching during concurrent registration.
    pub fn is_bundled_only(&self) -> bool {
        !self.state().options.system_fonts
    }

    /// Creates an empty document layer on top of the root shared layer.
    /// Passing a document collection does not expose its private faces.
    pub fn for_document(shared: &FontCollection, limits: &Limits) -> Self {
        let mut root = shared;
        while let Some(parent) = &root.layer.parent {
            root = parent;
        }
        Self::with_faces(
            limits,
            Vec::new(),
            Some(root.clone()),
            root.state().options.clone(),
        )
    }

    fn with_faces(
        limits: &Limits,
        faces: Vec<FontData>,
        parent: Option<FontCollection>,
        options: FontOptions,
    ) -> Self {
        Self {
            layer: Arc::new(Layer {
                id: allocate_layer_id(&NEXT_LAYER_ID).expect("font layer identity space exhausted"),
                limits: limits.clone(),
                generation: AtomicU64::new(0),
                match_cache_entries: options.match_cache_entries,
                whole_pixel_metrics: options.whole_pixel_metrics,
                caches: RwLock::new(LayerCaches::default()),
                outline_bounds: Mutex::new(outline::Cache::default()),
                state: Mutex::new(LayerState {
                    family_faces: Default::default(),
                    face_slots: Default::default(),
                    native_faces: Default::default(),
                    expansion: faces.iter().map(check::expansion).collect(),
                    descriptors: vec![None; faces.len()],
                    face_infos: faces.iter().map(matching::face_info).collect(),
                    native: fontique::Collection::new(fontique::CollectionOptions {
                        shared: false,
                        system_fonts: false,
                    }),
                    faces,
                    blob_bytes: 0,
                    descriptor_bytes: 0,
                    source_cache: fontique::SourceCache::default(),
                    retained_sources: Default::default(),
                    system_loaded: false,
                    local_names: Default::default(),
                    options,
                    generics: Default::default(),
                    fallbacks: Default::default(),
                }),
                parent,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, LayerState> {
        // A panic while holding the lock cannot leave the state inconsistent
        // (every update is a single push), so a poisoned lock is recovered.
        self.layer.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn caches(&self) -> RwLockReadGuard<'_, LayerCaches> {
        self.layer.caches.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_caches(&self) -> RwLockWriteGuard<'_, LayerCaches> {
        self.layer.caches.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Checks and registers a font file or collection. Returns the id of its
    /// first face. On error nothing is stored. Once local lookup has started,
    /// root additions must also fit the installed-name index budgets.
    pub fn register(&self, data: Vec<u8>) -> Result<FontId, FontError> {
        self.register_shared(data.into())
    }

    /// Like [`Self::register`], retaining the shared allocation.
    pub fn register_shared(&self, data: SharedFontBytes) -> Result<FontId, FontError> {
        let blob = Blob::new(data.data);
        let limits = &self.layer.limits;
        let faces = check::check_font(blob.as_ref(), limits)?;
        let mut state = self.state();
        let admission = state.admit(faces, BlobCharge::Fresh(data.retained_bytes), limits)?;
        let first = admission.first as u32;
        let local_names = state
            .local_names
            .prepare_registration(&state, &blob, 0, faces, limits)?;
        let registered = state.native.register_fonts(blob.clone(), None);
        let mut infos = vec![None; faces as usize];
        for (_, family) in registered {
            for info in family {
                if let Some(slot) = infos.get_mut(info.index() as usize) {
                    *slot = Some(info);
                }
            }
        }
        let faces = infos.into_iter().enumerate().map(|(index, info)| {
            let data = FontData::new(blob.clone(), index as u32);
            // Fonts without intrinsic family names can still be last resorts.
            let info = info.or_else(|| matching::face_info(&data));
            (data, info, None)
        });
        state.commit(admission, faces, true, false);
        if let Some(prepared) = local_names {
            let LayerState {
                local_names,
                face_infos,
                ..
            } = &mut *state;
            local_names.commit_registration(prepared, &face_infos[first as usize..]);
        }
        self.layer.generation.fetch_add(1, Ordering::SeqCst);
        Ok(FontId {
            layer: self.layer.id,
            index: first,
        })
    }

    /// Registers one selected sfnt/TTC face with CSS descriptors. The whole
    /// blob is checked and budgeted, but only the selected face is retained.
    /// An invalid descriptor, index or font leaves the layer unchanged.
    /// Descriptor payload/index allowances are checked before range validation
    /// and copied metadata; successful faces share the layer descriptor budget.
    pub fn register_face(
        &self,
        data: Vec<u8>,
        index: u32,
        descriptor: FontFaceDescriptor,
    ) -> Result<FontId, FontError> {
        self.register_shared_face(data.into(), index, descriptor)
    }

    /// Like [`Self::register_face`], retaining the shared allocation.
    pub fn register_shared_face(
        &self,
        data: SharedFontBytes,
        index: u32,
        descriptor: FontFaceDescriptor,
    ) -> Result<FontId, FontError> {
        let descriptor = self.prepare_descriptor(descriptor)?;
        self.register_face_data(FaceStorage::Fresh(data), index, descriptor)
    }

    fn check_descriptor_bytes(&self, retained: u64, additional: u64) -> Result<(), FontError> {
        let limits = &self.layer.limits;
        Limits::check(
            limits.max_font_descriptor_bytes,
            LimitKind::FontDescriptorBytes,
            additional,
        )?;
        Limits::check(
            limits.max_layer_descriptor_bytes,
            LimitKind::LayerDescriptorBytes,
            retained.saturating_add(additional),
        )?;
        Ok(())
    }

    fn prepare_descriptor(
        &self,
        descriptor: FontFaceDescriptor,
    ) -> Result<RegisteredDescriptor, FontError> {
        // O(1) size checks precede range/family validation and index allocation.
        self.check_descriptor_bytes(self.state().descriptor_bytes, descriptor.admitted_bytes())?;
        descriptor.validate()?;
        Ok(RegisteredDescriptor::new(descriptor))
    }

    fn register_source_blob(
        &self,
        blob: Blob<u8>,
        index: u32,
        descriptor: RegisteredDescriptor,
        source: Option<fontique::SourceId>,
    ) -> Result<FontId, FontError> {
        self.register_face_data(FaceStorage::Source(blob, source), index, descriptor)
    }

    fn register_face_data(
        &self,
        storage: FaceStorage,
        index: u32,
        descriptor: RegisteredDescriptor,
    ) -> Result<FontId, FontError> {
        let mut state = self.state();
        // Recheck under the publication lock: another registration can have
        // consumed the layer allowance since descriptor preparation.
        self.check_descriptor_bytes(state.descriptor_bytes, descriptor.bytes())?;
        let (blob, source, fresh_bytes) = match storage {
            FaceStorage::Fresh(data) => (Blob::new(data.data), None, Some(data.retained_bytes)),
            FaceStorage::Source(blob, source) => {
                let blob = source
                    .and_then(|id| state.retained_sources.get(&id).cloned())
                    .unwrap_or(blob);
                (blob, source, None)
            }
        };
        let limits = &self.layer.limits;
        let count = check::check_font(blob.as_ref(), limits)?;
        if index >= count {
            return Err(FontError::Malformed("face index out of bounds"));
        }
        // Unlike the S0 stub, a CSS face must have a usable cmap.
        let data = FontData::new(blob.clone(), index);
        let info = matching::face_info(&data)
            .ok_or(FontError::Malformed("face has no usable character map"))?;
        let native_identity = source.is_some();
        let charge = fresh_bytes.map_or(BlobCharge::Shared(&blob), BlobCharge::Fresh);
        let admission = state.admit(1, charge, limits)?;
        let id = FontId {
            layer: self.layer.id,
            index: admission.first as u32,
        };
        if let Some(source) = source {
            state.retained_sources.insert(source, blob.clone());
        }
        state.commit(
            admission,
            [(data, Some(info), Some(descriptor))],
            native_identity,
            false,
        );
        self.layer.generation.fetch_add(1, Ordering::SeqCst);
        Ok(id)
    }

    /// CSS descriptors of an explicitly registered face, including shared
    /// faces visible through this document layer.
    pub fn face_descriptor(&self, id: FontId) -> Option<FontFaceDescriptor> {
        if id.layer == self.layer.id {
            self.state()
                .descriptors
                .get(id.index as usize)?
                .as_ref()
                .map(|descriptor| (**descriptor).clone())
        } else {
            self.layer.parent.as_ref()?.face_descriptor(id)
        }
    }

    /// Check descriptor presence without copying its owned family and ranges.
    fn has_face_descriptor(&self, id: FontId) -> bool {
        if id.layer == self.layer.id {
            self.state()
                .descriptors
                .get(id.index as usize)
                .is_some_and(Option::is_some)
        } else {
            self.layer
                .parent
                .as_ref()
                .is_some_and(|parent| parent.has_face_descriptor(id))
        }
    }

    /// The `ascent-override`, `descent-override` and `line-gap-override`
    /// descriptors of a registered face, when any is set.
    pub(super) fn metric_overrides(&self, id: FontId) -> Option<[Option<f32>; 3]> {
        if id.layer == self.layer.id {
            let state = self.state();
            let d = state.descriptors.get(id.index as usize)?.as_ref()?;
            let overrides = [d.ascent_override, d.descent_override, d.line_gap_override];
            overrides.iter().any(Option::is_some).then_some(overrides)
        } else {
            self.layer.parent.as_ref()?.metric_overrides(id)
        }
    }

    /// Intrinsic OpenType family name for a face in this layer or its shared layer.
    ///
    /// The typographic family name is preferred when present, matching the
    /// platform catalog; otherwise the legacy family name is returned.
    pub fn family_name(&self, id: FontId) -> Option<String> {
        let data = self.font_data(id)?;
        let font = skrifa::FontRef::from_index(data.data.as_ref(), data.index).ok()?;
        let family_name = |id| {
            font.localized_strings(id)
                .english_or_first()
                .map(|family| family.to_string())
                .filter(|family| !family.is_empty())
        };
        family_name(skrifa::string::StringId::TYPOGRAPHIC_FAMILY_NAME)
            .or_else(|| family_name(skrifa::string::StringId::FAMILY_NAME))
    }

    /// Font data of a face in this layer or its shared layer: the font file's
    /// bytes (`FontData::data`, shared rather than copied) and the face's
    /// index within a collection file (`FontData::index`). Pass both to a
    /// font parser such as Skrifa (`FontRef::from_index`) to read outlines
    /// or tables for the [`FontId`] of a [`crate::GlyphRunView`].
    pub fn font_data(&self, id: FontId) -> Option<FontData> {
        self.shaping_face(id).map(|(data, _)| data)
    }

    pub(crate) fn shaping_face(&self, id: FontId) -> Option<(FontData, Expansion)> {
        #[cfg(test)]
        FONT_DATA_ACQUISITIONS.with(|count| count.set(count.get() + 1));
        if id.layer == self.layer.id {
            let state = self.state();
            let i = id.index as usize;
            Some((state.faces.get(i)?.clone(), state.expansion[i]))
        } else {
            self.layer.parent.as_ref().and_then(|p| p.shaping_face(id))
        }
    }

    /// Color glyph tables of a face in this layer or its shared layer, read
    /// from its table headers on each call. See [`ColorGlyphFormats`].
    pub fn color_glyph_formats(&self, id: FontId) -> Option<ColorGlyphFormats> {
        self.font_data(id)
            .map(|data| ColorGlyphFormats::from_font_data(&data))
    }

    /// Incremented by every successful font registration in this layer.
    /// The shared layer also increments when [`Self::set_generic_families`]
    /// or [`Self::set_fallback_families`] is called, including through a
    /// document collection. Those calls leave the document counter unchanged.
    /// Use [`Self::generations`] to key reuse that depends on both layers.
    pub fn generation(&self) -> u64 {
        self.layer.generation.load(Ordering::SeqCst)
    }

    /// Current `(shared generation, document generation)` counters.
    /// Shared collections return `(generation, None)`; document collections
    /// return `(shared.generation(), Some(document.generation()))`.
    ///
    /// Use both counters to invalidate retained font selections or paragraph
    /// reuse: shared generic/fallback changes affect a document even when its
    /// own [`Self::generation`] has not changed. Reading these counters does
    /// not enumerate fonts or acquire the font catalog lock.
    /// Compare these counters within the same collection or its clones. Reuse
    /// across different collections also needs collection identity, available
    /// via [`Self::layer_handle`] and [`WeakFontLayer::id`].
    pub fn generations(&self) -> (u64, Option<u64>) {
        match &self.layer.parent {
            Some(shared) => (shared.generation(), Some(self.generation())),
            None => (self.generation(), None),
        }
    }

    /// Placeholder for font matching: the first face of a document layer,
    /// otherwise the shared stub face.
    pub(crate) fn primary_font(&self) -> FontId {
        match &self.layer.parent {
            Some(shared) if self.state().faces.is_empty() => shared.primary_font(),
            _ => FontId {
                layer: self.layer.id,
                index: 0,
            },
        }
    }

    /// Process-unique identity of this layer. Identities are never reused,
    /// so together with [`Self::generations`] it keys results that outlive
    /// one call.
    pub(crate) fn layer_id(&self) -> u32 {
        self.layer.id
    }

    /// Weak lifecycle observer for this layer.
    pub fn layer_handle(&self) -> WeakFontLayer {
        WeakFontLayer {
            id: self.layer.id,
            layer: Arc::downgrade(&self.layer),
        }
    }

    /// Shared, entry-count-bounded HarfRust font for a registered face.
    /// The font owns a shared reference to the registered bytes. Returned
    /// handles remain usable after LRU eviction or collection drop. Zero
    /// disables retention without disabling shaping.
    ///
    /// This returns `Arc<harfrust::Font>`. Prepare it with
    /// `harfrust::ShaperFont::new`, or use `Font::instance_builder` to select
    /// variation coordinates before shaping.
    pub fn shaper_data(&self, id: FontId) -> Option<Arc<harfrust::Font>> {
        if id.layer != self.layer.id {
            return self.layer.parent.as_ref()?.shaper_data(id);
        }
        if let Some(shaper) = self.caches().shapers.get(id.index) {
            return Some(shaper);
        }
        // Clone the face under the catalog lock, then build without either
        // lock. Concurrent misses can build redundantly but retain one handle.
        let data = self.state().faces.get(id.index as usize)?.clone();
        let source: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(data.data.clone());
        let shaper = Arc::new(harfrust::Font::new(source, data.index)?);
        let cap = self
            .layer
            .limits
            .max_shaper_cache_entries
            .unwrap_or(u64::MAX);
        let mut caches = self.write_caches();
        if let Some(existing) = caches.shapers.get(id.index) {
            return Some(existing);
        }
        caches.shapers.insert(id.index, shaper.clone(), cap);
        Some(shaper)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{LimitKind, Limits};

    fn font_bytes() -> Vec<u8> {
        sfnt::build_sfnt(&[])
    }

    #[test]
    fn shared_layer_has_a_stub_face() {
        let fonts = FontCollection::new(&Limits::default());
        let id = fonts.primary_font();
        assert_eq!(id.index(), 0);
        assert!(fonts.font_data(id).is_some());
        assert_eq!(fonts.generations(), (0, None));
    }

    #[test]
    fn document_of_document_normalizes_to_root_shared_layer() {
        let limits = Limits::default();
        let shared = FontCollection::new(&limits);
        let first = FontCollection::for_document(&shared, &limits);
        let private = first.register(font_bytes()).unwrap();
        let mut doc = first;
        for _ in 0..100 {
            doc = FontCollection::for_document(&doc, &limits);
        }
        assert_eq!(doc.layer.parent.as_ref().unwrap().layer.id, shared.layer.id);
        assert!(doc.font_data(private).is_none());
        assert_eq!(doc.generations(), (0, Some(0)));
    }

    #[test]
    fn register_bumps_generation_and_returns_first_face() {
        let fonts = FontCollection::new(&Limits::default());
        let id = fonts.register(font_bytes()).unwrap();
        assert_eq!(id.index(), 1);
        assert_eq!(fonts.generation(), 1);
        assert_eq!(fonts.font_data(id).unwrap().index, 0);
    }

    #[test]
    fn rejected_fonts_leave_the_layer_unchanged() {
        let fonts = FontCollection::new(&Limits::default());
        assert!(fonts.register(vec![1, 2, 3]).is_err());
        assert_eq!(fonts.generation(), 0);
    }

    #[test]
    fn collection_admission_is_atomic_and_charges_the_blob_once() {
        // Two valid faces share one sfnt offset in this collection.
        let mut bytes = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        bytes.extend_from_slice(&20_u32.to_be_bytes());
        bytes.extend_from_slice(&20_u32.to_be_bytes());
        bytes.extend_from_slice(&font_bytes());
        for (max_faces, max_bytes, kind) in [
            (2, 0, LimitKind::FacesPerLayer),
            (3, bytes.len() as u64 - 1, LimitKind::LayerBlobBytes),
        ] {
            let fonts = crate::test_support::fonts::collection(&Limits {
                max_faces_per_layer: Some(max_faces),
                max_layer_blob_bytes: Some(max_bytes),
                ..Default::default()
            });
            assert!(
                matches!(fonts.register(bytes.clone()), Err(FontError::Limit(e)) if e.kind == kind)
            );
            let state = fonts.state();
            assert_eq!(state.faces.len(), 1);
            assert_eq!(state.face_infos.len(), 1);
            assert_eq!(state.descriptors.len(), 1);
            assert_eq!(state.blob_bytes, 0);
            assert_eq!(state.descriptor_bytes, 0);
            assert!(state.face_slots.is_empty());
            assert!(state.family_faces.is_empty());
            assert!(state.native_faces.is_empty());
            assert!(state.retained_sources.is_empty());
            assert_eq!(fonts.generation(), 0);
        }
        let fonts = crate::test_support::fonts::collection(&Limits {
            max_faces_per_layer: Some(3),
            max_layer_blob_bytes: Some(bytes.len() as u64),
            ..Default::default()
        });
        let first = fonts.register(bytes.clone()).unwrap();
        let state = fonts.state();
        assert_eq!(first.index(), 1);
        assert_eq!(state.faces.len(), 3);
        assert_eq!(state.face_infos.len(), 3);
        assert_eq!(state.descriptors.len(), 3);
        assert_eq!(state.face_slots.len(), 2);
        assert_eq!(state.blob_bytes, bytes.len() as u64);
        assert_eq!(fonts.generation(), 1);
    }

    #[test]
    fn layer_budgets_are_checked_before_storing() {
        let limits = Limits {
            max_faces_per_layer: Some(2), // the stub face counts
            ..Default::default()
        };
        let fonts = FontCollection::new(&limits);
        fonts.register(font_bytes()).unwrap();
        match fonts.register(font_bytes()) {
            Err(FontError::Limit(e)) => assert_eq!(e.kind, LimitKind::FacesPerLayer),
            other => panic!("expected FacesPerLayer, got {other:?}"),
        }

        let limits = Limits {
            max_layer_blob_bytes: Some(15),
            ..Default::default()
        };
        let doc = FontCollection::for_document(&FontCollection::new(&Limits::default()), &limits);
        doc.register(font_bytes()).unwrap(); // 12 bytes
        match doc.register(font_bytes()) {
            Err(FontError::Limit(e)) => assert_eq!(e.kind, LimitKind::LayerBlobBytes),
            other => panic!("expected LayerBlobBytes, got {other:?}"),
        }
    }

    #[test]
    fn document_layers_are_isolated() {
        let shared = FontCollection::new(&Limits::default());
        let a = FontCollection::for_document(&shared, &Limits::default());
        let b = FontCollection::for_document(&shared, &Limits::default());
        let id = a.register(font_bytes()).unwrap();
        assert!(a.font_data(id).is_some());
        assert!(b.font_data(id).is_none());
        assert!(shared.font_data(id).is_none());
        // Shared faces are visible through a document layer.
        assert!(a.font_data(shared.primary_font()).is_some());
        assert_eq!(a.primary_font(), id);
        assert_eq!(b.primary_font(), shared.primary_font());
        assert_eq!(a.generations(), (0, Some(1)));
    }

    #[test]
    fn stub_metrics_scale_with_size() {
        let fonts = FontCollection::new(&Limits::default());
        let m = fonts.metrics(fonts.primary_font(), 10.0);
        assert_eq!((m.ascent, m.descent, m.line_gap), (8.0, 2.0, 0.0));
    }

    #[test]
    fn collection_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FontCollection>();
    }
}

#[cfg(test)]
mod browser_tests;
#[cfg(test)]
pub(crate) use browser_tests::test_font as test_font_bytes;
#[cfg(test)]
mod cache_tests;
