//! Structural check of font blobs before registration.

use std::{collections::HashMap, fmt};

use crate::limits::{LimitExceeded, LimitKind, Limits};

/// Why a font blob was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontError {
    Limit(LimitExceeded),
    Malformed(&'static str),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(e) => e.fmt(f),
            Self::Malformed(what) => write!(f, "malformed font: {what}"),
        }
    }
}

impl std::error::Error for FontError {}

impl From<LimitExceeded> for FontError {
    fn from(e: LimitExceeded) -> Self {
        Self::Limit(e)
    }
}

pub(super) const TRUNCATED: FontError = FontError::Malformed("truncated or out of bounds");

#[cfg(test)]
std::thread_local! {
    static FACE_VALIDATION_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(super) fn offset(base: usize, add: usize) -> Result<usize, FontError> {
    base.checked_add(add).ok_or(TRUNCATED)
}

pub(super) fn read_u16(data: &[u8], at: usize) -> Result<u16, FontError> {
    let bytes = data.get(at..offset(at, 2)?).ok_or(TRUNCATED)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

pub(super) fn read_u32(data: &[u8], at: usize) -> Result<u32, FontError> {
    let bytes = data.get(at..offset(at, 4)?).ok_or(TRUNCATED)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Shared by all logical faces in one blob, including aliased directories.
#[derive(Clone, Copy, Default)]
struct ValidationBudget {
    work: u64,
    lookups: u64,
    subtables: u64,
}

impl ValidationBudget {
    fn since(self, before: Self) -> Self {
        Self {
            work: self.work - before.work,
            lookups: self.lookups - before.lookups,
            subtables: self.subtables - before.subtables,
        }
    }

    fn charge(&mut self, face: Self, limits: &Limits) -> Result<(), FontError> {
        for (total, amount, limit, kind) in [
            (
                &mut self.lookups,
                face.lookups,
                limits.max_layout_lookups,
                LimitKind::LayoutLookups,
            ),
            (
                &mut self.subtables,
                face.subtables,
                limits.max_layout_subtables,
                LimitKind::LayoutSubtables,
            ),
            (
                &mut self.work,
                face.work,
                limits.max_font_cache_items,
                LimitKind::FontCacheItems,
            ),
        ] {
            *total = total.checked_add(amount).ok_or(TRUNCATED)?;
            Limits::check(limit, kind, *total)?;
        }
        Ok(())
    }
}

/// Checks a font file or collection against `limits` and returns its number
/// of faces.
pub(crate) fn check_font(data: &[u8], limits: &Limits) -> Result<u32, FontError> {
    Limits::check(
        limits.max_font_blob_bytes,
        LimitKind::FontBlobBytes,
        data.len() as u64,
    )?;
    let mut budget = ValidationBudget::default();
    if data.get(0..4) == Some(b"ttcf".as_slice()) {
        let count = read_u32(data, 8)?;
        Limits::check(limits.max_ttc_faces, LimitKind::TtcFaces, u64::from(count))?;
        if count == 0 {
            return Err(FontError::Malformed("empty font collection"));
        }
        let mut checked_faces = HashMap::new();
        for i in 0..count as usize {
            let face = read_u32(data, offset(12, 4 * i)?)? as usize;
            // TTC indexes may alias the same face directory. Its bytes and
            // structural work are identical. Validate once, but charge every
            // logical face for the downstream caches it can create.
            if let Some(usage) = checked_faces.get(&face) {
                budget.charge(*usage, limits)?;
            } else {
                let before = budget;
                check_face(data, face, &mut budget, limits)?;
                checked_faces.insert(face, budget.since(before));
            }
        }
        Ok(count)
    } else {
        check_face(data, 0, &mut budget, limits)?;
        Ok(1)
    }
}

fn check_face(
    data: &[u8],
    face: usize,
    budget: &mut ValidationBudget,
    limits: &Limits,
) -> Result<(), FontError> {
    #[cfg(test)]
    FACE_VALIDATION_CALLS.with(|calls| calls.set(calls.get() + 1));
    if !matches!(
        data.get(face..offset(face, 4)?),
        Some(b"\0\x01\0\0" | b"OTTO" | b"true" | b"typ1")
    ) {
        return Err(FontError::Malformed("unsupported sfnt signature"));
    }
    let num_tables = read_u16(data, offset(face, 4)?)? as usize;
    let ValidationBudget {
        work,
        lookups,
        subtables,
    } = budget;
    for i in 0..num_tables {
        let record = offset(offset(face, 12)?, 16 * i)?;
        let tag = data.get(record..offset(record, 4)?).ok_or(TRUNCATED)?;
        let start = read_u32(data, offset(record, 8)?)? as usize;
        let len = read_u32(data, offset(record, 12)?)? as usize;
        let table = data.get(start..offset(start, len)?).ok_or(TRUNCATED)?;
        match tag {
            b"GSUB" | b"GPOS" => {
                count_layout(table, tag == b"GSUB", lookups, subtables, work, limits)?
            }
            b"GDEF" => super::structure::check_gdef(table, work, limits)?,
            b"morx" | b"kern" | b"kerx" => {
                super::structure::check_aat(table, tag, subtables, work, limits)?
            }
            b"fvar" => check_variation_axes(table, limits)?,
            _ => {}
        }
    }
    Ok(())
}

fn check_variation_axes(table: &[u8], limits: &Limits) -> Result<(), FontError> {
    use skrifa::raw::{FontData, FontRead, tables::fvar::Fvar};

    let count = read_u16(table, 8)?;
    Limits::check(limits.max_font_axes, LimitKind::FontAxes, u64::from(count))?;
    // Match the record interpretation used by matching and shaping. The
    // parser can return an empty slice for a truncated, nonempty axis array.
    let fvar = Fvar::read(FontData::new(table)).map_err(|_| TRUNCATED)?;
    let axes = fvar.axes().map_err(|_| TRUNCATED)?;
    if axes.len() != usize::from(count) {
        return Err(TRUNCATED);
    }
    for axis in axes {
        // Compare signed 16.16 values before f32 rounding can erase disorder.
        let min = axis.min_value().to_bits();
        let default = axis.default_value().to_bits();
        let max = axis.max_value().to_bits();
        if min > default || default > max {
            return Err(FontError::Malformed("invalid variation axis range"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Expansion {
    None,
    Terminal(u16),
    General,
}

/// A single substitution whose output never matches its input can
/// expand a glyph only once, even if several features use the lookup.
fn terminal_substitution(table: &[u8], sub: usize) -> Result<Expansion, FontError> {
    let coverage = sub + usize::from(read_u16(table, sub + 2)?);
    if read_u16(table, sub)? != 1
        || read_u16(table, sub + 4)? != 1
        || read_u16(table, coverage)? != 1
        || read_u16(table, coverage + 2)? != 1
    {
        return Ok(Expansion::General);
    }
    let source = read_u16(table, coverage + 4)?;
    let seq = sub + usize::from(read_u16(table, sub + 6)?);
    let len = read_u16(table, seq)?;
    for i in 0..usize::from(len) {
        if read_u16(table, seq + 2 + i * 2)? == source {
            return Ok(Expansion::General);
        }
    }
    Ok(Expansion::Terminal(len.max(1)))
}

/// Inspect the validated lookup list once per face. Contextual lookups
/// can invoke any entry, including an extension wrapping MultipleSubst.
pub(super) fn expansion(face: &peniko::FontData) -> Expansion {
    let Ok(font) = skrifa::FontRef::from_index(face.data.as_ref(), face.index) else {
        return Expansion::General;
    };
    let Some(table) = font.table_data(skrifa::raw::types::Tag::new(b"GSUB")) else {
        return Expansion::None;
    };
    multiple_lookup(table.as_bytes()).unwrap_or(Expansion::General)
}

fn multiple_lookup(table: &[u8]) -> Result<Expansion, FontError> {
    let list = usize::from(read_u16(table, 8)?);
    if list == 0 {
        return Ok(Expansion::None);
    }
    // Emoji fonts also use MultipleSubst solely for deletion. Bound the
    // additional sequence inspection independently of aliased offsets.
    let mut remaining = 1024usize;
    let count = usize::from(read_u16(table, list)?);
    for i in 0..count {
        let lookup = list + usize::from(read_u16(table, list + 2 + 2 * i)?);
        let kind = read_u16(table, lookup)?;
        if !matches!(kind, 2 | 7) {
            continue;
        }
        let subtables = usize::from(read_u16(table, lookup + 4)?);
        for j in 0..subtables {
            let sub = lookup + usize::from(read_u16(table, lookup + 6 + 2 * j)?);
            if kind == 7 {
                if read_u16(table, sub + 2)? == 2 {
                    return Ok(Expansion::General);
                }
                continue;
            }
            let sequences = usize::from(read_u16(table, sub + 4)?);
            if sequences > remaining {
                return Ok(Expansion::General);
            }
            remaining -= sequences;
            for k in 0..sequences {
                let seq = sub + usize::from(read_u16(table, sub + 6 + 2 * k)?);
                if read_u16(table, seq)? > 1 {
                    return if count == 1 && subtables == 1 {
                        terminal_substitution(table, sub)
                    } else {
                        Ok(Expansion::General)
                    };
                }
            }
        }
    }
    Ok(Expansion::None)
}

/// Counts lookups and subtables per reference: a Lookup referenced by N
/// LookupList entries is counted N times, and so are its subtables. This is
/// the number of cache entries the shaper creates. Extension subtables
/// resolve to exactly one subtable each, so the declared count is exact.
/// Stops at the first exceeded limit, so the walk is bounded.
fn count_layout(
    table: &[u8],
    is_subst: bool,
    lookups: &mut u64,
    subtables: &mut u64,
    work: &mut u64,
    limits: &Limits,
) -> Result<(), FontError> {
    let list = read_u16(table, 8)? as usize;
    if list == 0 {
        return Ok(());
    }
    let count = read_u16(table, list)?;
    *lookups = lookups.checked_add(u64::from(count)).ok_or(TRUNCATED)?;
    Limits::check(
        limits.max_layout_lookups,
        LimitKind::LayoutLookups,
        *lookups,
    )?;
    for i in 0..count as usize {
        let lookup = offset(list, read_u16(table, offset(list, 2 + 2 * i)?)? as usize)?;
        let declared = read_u16(table, offset(lookup, 4)?)?;
        *subtables = subtables
            .checked_add(u64::from(declared))
            .ok_or(TRUNCATED)?;
        Limits::check(
            limits.max_layout_subtables,
            LimitKind::LayoutSubtables,
            *subtables,
        )?;
        let kind = read_u16(table, lookup)?;
        for j in 0..declared as usize {
            let subtable = offset(
                lookup,
                read_u16(table, offset(lookup, 6 + 2 * j)?)? as usize,
            )?;
            super::structure::check_subtable(table, subtable, kind, is_subst, work, limits)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::sfnt::{amplifying_layout_table, build_sfnt};
    use crate::limits::{LimitKind, Limits};

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn accepts_plain_font_and_counts_one_face() {
        let font = build_sfnt(&[(*b"GSUB", amplifying_layout_table(2, 2))]);
        assert_eq!(check_font(&font, &limits()), Ok(1));
        assert_eq!(check_font(&build_sfnt(&[]), &limits()), Ok(1));
    }

    #[test]
    fn rejects_duplicate_subtable_references() {
        // About 48 KiB of GSUB that would expand to 8192 * 8192 cache entries.
        let font = build_sfnt(&[(*b"GSUB", amplifying_layout_table(8192, 8192))]);
        let mut l = limits();
        l.max_layout_lookups = None;
        match check_font(&font, &l) {
            Err(FontError::Limit(e)) => assert_eq!(e.kind, LimitKind::LayoutSubtables),
            other => panic!("expected LayoutSubtables limit, got {other:?}"),
        }
    }

    #[test]
    fn rejects_duplicate_lookup_references() {
        let font = build_sfnt(&[(*b"GPOS", amplifying_layout_table(8192, 1))]);
        match check_font(&font, &limits()) {
            Err(FontError::Limit(e)) => assert_eq!(e.kind, LimitKind::LayoutLookups),
            other => panic!("expected LayoutLookups limit, got {other:?}"),
        }
    }

    #[test]
    fn gsub_and_gpos_share_one_budget() {
        let font = build_sfnt(&[
            (*b"GSUB", amplifying_layout_table(1, 3)),
            (*b"GPOS", amplifying_layout_table(1, 3)),
        ]);
        let mut l = limits();
        l.max_layout_subtables = Some(5);
        assert!(matches!(check_font(&font, &l), Err(FontError::Limit(_))));
        l.max_layout_subtables = Some(6);
        assert_eq!(check_font(&font, &l), Ok(1));
    }

    #[test]
    fn rejects_truncated_and_out_of_bounds_data() {
        assert!(matches!(
            check_font(&[0, 1, 0], &limits()),
            Err(FontError::Malformed(_))
        ));
        let mut font = build_sfnt(&[(*b"GSUB", amplifying_layout_table(2, 2))]);
        font.truncate(30);
        assert!(matches!(
            check_font(&font, &limits()),
            Err(FontError::Malformed(_))
        ));
    }

    #[test]
    fn enforces_blob_size_axis_and_collection_limits() {
        let mut l = limits();
        l.max_font_blob_bytes = Some(4);
        assert!(matches!(
            check_font(&build_sfnt(&[]), &l),
            Err(FontError::Limit(_))
        ));

        let mut fvar = vec![0u8; 16];
        fvar[8..10].copy_from_slice(&2u16.to_be_bytes());
        let mut l = limits();
        l.max_font_axes = Some(1);
        let font = build_sfnt(&[(*b"fvar", fvar)]);
        assert!(matches!(check_font(&font, &l), Err(FontError::Limit(_))));

        // 'ttcf' header claiming 3 faces.
        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&3u32.to_be_bytes());
        let mut l = limits();
        l.max_ttc_faces = Some(2);
        match check_font(&ttc, &l) {
            Err(FontError::Limit(e)) => assert_eq!(e.kind, LimitKind::TtcFaces),
            other => panic!("expected TtcFaces limit, got {other:?}"),
        }
    }

    #[test]
    fn counts_faces_in_a_collection() {
        let face = build_sfnt(&[]);
        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&2u32.to_be_bytes());
        let first = 12 + 8;
        ttc.extend_from_slice(&(first as u32).to_be_bytes());
        ttc.extend_from_slice(&((first + face.len()) as u32).to_be_bytes());
        ttc.extend_from_slice(&face);
        ttc.extend_from_slice(&face);
        assert_eq!(check_font(&ttc, &limits()), Ok(2));
    }

    #[test]
    fn repeated_ttc_face_offsets_are_validated_once() {
        let count = 64u32;
        let face = build_sfnt(&[(*b"GSUB", amplifying_layout_table(4, 4))]);
        let face_offset = 12 + count as usize * 4;
        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&count.to_be_bytes());
        for _ in 0..count {
            ttc.extend_from_slice(&(face_offset as u32).to_be_bytes());
        }
        ttc.extend_from_slice(&face);

        FACE_VALIDATION_CALLS.with(|calls| calls.set(0));
        assert_eq!(check_font(&ttc, &limits()), Ok(count));
        assert_eq!(FACE_VALIDATION_CALLS.with(|calls| calls.get()), 1);
    }

    // Distinct face directories can still share all table bytes in a TTC.
    fn shared_layout_collection(count: u32, alias_faces: bool) -> Vec<u8> {
        let mut layout = amplifying_layout_table(1, 1);
        // One format-2 coverage range expands to 100 glyph visits per face.
        let end = layout.len();
        layout[end - 4..end].copy_from_slice(&[0, 2, 0, 1]);
        layout.extend_from_slice(&[0, 0, 0, 99, 0, 0]);
        let mut face = build_sfnt(&[(*b"GSUB", layout)]);
        let first = 12 + count as usize * 4;
        let directories = if alias_faces { 1 } else { count as usize };
        let table = first + directories * 28;
        face[20..24].copy_from_slice(&(table as u32).to_be_bytes());
        let mut ttc = b"ttcf\0\x01\0\0".to_vec();
        ttc.extend_from_slice(&count.to_be_bytes());
        for i in 0..count as usize {
            let at = first + if alias_faces { 0 } else { i * 28 };
            ttc.extend_from_slice(&(at as u32).to_be_bytes());
        }
        for _ in 0..directories {
            ttc.extend_from_slice(&face[..28]);
        }
        ttc.extend_from_slice(&face[28..]);
        ttc
    }

    #[test]
    fn ttc_faces_share_validation_budgets_even_when_their_bytes_alias() {
        for alias_faces in [false, true] {
            let ttc = shared_layout_collection(64, alias_faces);
            for (kind, below, exact) in [
                (LimitKind::LayoutLookups, 63, 64),
                (LimitKind::LayoutSubtables, 63, 64),
                (LimitKind::FontCacheItems, 6399, 6400),
            ] {
                let mut limits = Limits::unlimited();
                let field = match kind {
                    LimitKind::LayoutLookups => &mut limits.max_layout_lookups,
                    LimitKind::LayoutSubtables => &mut limits.max_layout_subtables,
                    LimitKind::FontCacheItems => &mut limits.max_font_cache_items,
                    _ => unreachable!(),
                };
                *field = Some(below);
                assert!(
                    matches!(check_font(&ttc, &limits), Err(FontError::Limit(e)) if e.kind == kind),
                    "alias_faces={alias_faces}, kind={kind:?}"
                );
                match kind {
                    LimitKind::LayoutLookups => limits.max_layout_lookups = Some(exact),
                    LimitKind::LayoutSubtables => limits.max_layout_subtables = Some(exact),
                    LimitKind::FontCacheItems => limits.max_font_cache_items = Some(exact),
                    _ => unreachable!(),
                }
                assert_eq!(check_font(&ttc, &limits), Ok(64));
                assert_eq!(check_font(&ttc, &Limits::unlimited()), Ok(64));
            }
        }
    }

    #[test]
    fn ttc_validation_stops_as_soon_as_the_collection_work_budget_is_exceeded() {
        let limits = Limits {
            max_font_cache_items: Some(150),
            ..Default::default()
        };
        for (alias_faces, expected_calls) in [(false, 2), (true, 1)] {
            FACE_VALIDATION_CALLS.with(|calls| calls.set(0));
            assert!(matches!(
                check_font(&shared_layout_collection(64, alias_faces), &limits),
                Err(FontError::Limit(e)) if e.kind == LimitKind::FontCacheItems
            ));
            assert_eq!(
                FACE_VALIDATION_CALLS.with(|calls| calls.get()),
                expected_calls
            );
        }
    }

    #[test]
    fn over_budget_collections_are_rejected_before_public_registration_mutates_state() {
        use crate::font::{FontFaceDescriptor, FontSource};

        let limits = Limits {
            max_font_cache_items: Some(150),
            ..Default::default()
        };
        let descriptor = FontFaceDescriptor {
            family: "Collection".into(),
            ..Default::default()
        };
        for alias_faces in [false, true] {
            let ttc = shared_layout_collection(64, alias_faces);
            for entry in 0..3 {
                let fonts = crate::test_support::fonts::collection(&limits);
                let result = match entry {
                    0 => fonts.register(ttc.clone()),
                    1 => fonts.register_face(ttc.clone(), 0, descriptor.clone()),
                    _ => fonts.register_sources(
                        descriptor.clone(),
                        vec![FontSource::Data(ttc.clone(), 0)],
                    ),
                };
                assert!(
                    matches!(result, Err(FontError::Limit(e)) if e.kind == LimitKind::FontCacheItems)
                );
                assert_eq!(fonts.generation(), 0);
                let state = fonts.state();
                assert_eq!(state.faces.len(), 1); // Only the built-in stub.
                assert_eq!(state.blob_bytes, 0);
                assert_eq!(state.descriptor_bytes, 0);
            }
        }
    }

    #[test]
    fn incomplete_variation_axes_are_rejected_instead_of_becoming_static() {
        let font = crate::font::browser_tests::font_with_axes(&[(*b"wght", [100, 400, 900])]);
        let font = skrifa::FontRef::new(&font).unwrap();
        let fvar = font
            .table_data(skrifa::raw::types::Tag::new(b"fvar"))
            .unwrap()
            .as_bytes();
        for len in [10, 15, 16, 35] {
            let bytes = build_sfnt(&[(*b"fvar", fvar[..len].to_vec())]);
            assert!(
                matches!(check_font(&bytes, &limits()), Err(FontError::Malformed(_))),
                "length {len}"
            );
        }
        for start in [0u16, u16::MAX] {
            let mut table = fvar.to_vec();
            table[4..6].copy_from_slice(&start.to_be_bytes());
            let bytes = build_sfnt(&[(*b"fvar", table)]);
            assert!(
                matches!(check_font(&bytes, &limits()), Err(FontError::Malformed(_))),
                "offset {start}"
            );
        }
    }

    #[test]
    fn variation_axis_order_is_checked_before_fixed_values_round_to_floats() {
        let mut fvar = vec![0, 1, 0, 0, 0, 16, 0, 2, 0, 1, 0, 20, 0, 0, 0, 4];
        fvar.extend(*b"TEST");
        for value in [i32::MAX - 1, i32::MAX, i32::MAX - 1] {
            fvar.extend(value.to_be_bytes());
        }
        fvar.extend([0, 0, 1, 0]);
        let font = build_sfnt(&[(*b"fvar", fvar)]);
        assert!(matches!(
            check_font(&font, &limits()),
            Err(FontError::Malformed(_))
        ));
    }

    #[test]
    fn a_collection_with_invalid_axes_in_a_later_face_is_rejected() {
        let mut ttc = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        let good = crate::font::browser_tests::font_with_axes(&[(*b"wght", [100, 400, 900])]);
        let bad = crate::font::browser_tests::font_with_axes(&[(*b"opsz", [72, 12, 8])]);
        let offsets = [20usize, 20 + good.len()];
        for at in offsets {
            ttc.extend((at as u32).to_be_bytes());
        }
        for (mut face, at) in [(good, offsets[0]), (bad, offsets[1])] {
            let count = u16::from_be_bytes(face[4..6].try_into().unwrap()) as usize;
            for index in 0..count {
                let field = 12 + index * 16 + 8;
                let start = read_u32(&face, field).unwrap();
                face[field..field + 4].copy_from_slice(&(start + at as u32).to_be_bytes());
            }
            ttc.extend(face);
        }
        assert!(matches!(
            check_font(&ttc, &limits()),
            Err(FontError::Malformed(_))
        ));
    }
}

#[cfg(test)]
mod browser_structure_tests {
    use super::*;
    use crate::font::sfnt::build_sfnt;

    #[test]
    fn rejects_non_sfnt_signature_before_retaining_any_data() {
        let mut data = build_sfnt(&[]);
        data[..4].copy_from_slice(b"wOFF");
        assert!(check_font(&data, &Limits::default()).is_err());
    }

    #[test]
    fn gdef_repeated_mark_coverages_count_work_per_reference() {
        let mut gdef = vec![0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 14];
        // MarkGlyphSetsDef: format 1, two refs to one 100-glyph coverage.
        gdef.extend_from_slice(&[0, 1, 0, 2, 0, 0, 0, 12, 0, 0, 0, 12]);
        gdef.extend_from_slice(&[0, 2, 0, 1, 0, 0, 0, 99, 0, 0]);
        let data = build_sfnt(&[(*b"GDEF", gdef)]);
        let limits = Limits {
            max_font_cache_items: Some(199),
            ..Default::default()
        };
        assert!(
            matches!(check_font(&data,&limits),Err(FontError::Limit(e)) if e.kind==LimitKind::FontCacheItems)
        );
        let limits = Limits {
            max_font_cache_items: Some(202),
            ..Default::default()
        };
        assert_eq!(check_font(&data, &limits), Ok(1));
    }

    #[test]
    fn empty_mark_sets_share_the_work_budget_across_table_references() {
        for format in [1u16, 2] {
            let mut gdef = vec![0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 14];
            // Two mark sets reference the same empty coverage.
            gdef.extend_from_slice(&[0, 1, 0, 2, 0, 0, 0, 12, 0, 0, 0, 12]);
            gdef.extend_from_slice(&format.to_be_bytes());
            gdef.extend_from_slice(&0u16.to_be_bytes());
            let single = build_sfnt(&[(*b"GDEF", gdef.clone())]);
            let mut duplicated = build_sfnt(&[(*b"GDEF", gdef.clone()), (*b"GDEF", gdef)]);
            // Alias both directory entries to the same table bytes.
            let first_offset = duplicated[20..24].to_vec();
            duplicated[36..40].copy_from_slice(&first_offset);
            let mut limits = Limits {
                max_font_cache_items: Some(2),
                ..Default::default()
            };
            assert_eq!(check_font(&single, &limits), Ok(1));
            limits.max_font_cache_items = Some(3);
            assert!(matches!(
                check_font(&duplicated, &limits),
                Err(FontError::Limit(e)) if e.kind == LimitKind::FontCacheItems
            ));
            limits.max_font_cache_items = Some(4);
            assert_eq!(check_font(&duplicated, &limits), Ok(1));
        }
    }

    #[test]
    fn aat_declared_cache_arrays_are_checked_before_parsing_subtables() {
        for (tag, header) in [
            (*b"morx", vec![0, 2, 0, 0, 0, 0, 0, 100]),
            (*b"kerx", vec![0, 2, 0, 0, 0, 0, 0, 100]),
            (*b"kern", vec![0, 0, 0, 100]),
        ] {
            let data = build_sfnt(&[(tag, header)]);
            let limits = Limits {
                max_layout_subtables: Some(50),
                ..Default::default()
            };
            assert!(matches!(
                check_font(&data, &limits),
                Err(FontError::Limit(_))
            ));
        }
    }

    #[test]
    fn duplicated_layout_coverages_are_charged_for_each_digest() {
        // Two identical lookup refs, each with one SingleSubst coverage of 100 glyphs.
        let mut layout = crate::font::sfnt::amplifying_layout_table(2, 1);
        let end = layout.len();
        layout[end - 4..end].copy_from_slice(&[0, 2, 0, 1]);
        layout.extend_from_slice(&[0, 0, 0, 99, 0, 0]);
        let font = build_sfnt(&[(*b"GSUB", layout)]);
        let limits = Limits {
            max_font_cache_items: Some(199),
            ..Default::default()
        };
        assert!(
            matches!(check_font(&font,&limits),Err(FontError::Limit(e)) if e.kind==LimitKind::FontCacheItems)
        );
    }
}

#[cfg(test)]
mod class_budget_tests {
    use super::*;
    #[test]
    fn contextual_class_arrays_are_charged_before_the_shaper_sees_them() {
        let mut layout = crate::font::sfnt::amplifying_layout_table(1, 1);
        layout[14..16].copy_from_slice(&5u16.to_be_bytes()); // GSUB Context
        layout.truncate(22);
        for word in [2u16, 8, 14, 0, 1, 1, 0, 1, 0, 100] {
            layout.extend_from_slice(&word.to_be_bytes());
        }
        layout.extend(std::iter::repeat_n(0, 200));
        let bytes = crate::font::sfnt::build_sfnt(&[(*b"GSUB", layout)]);
        let limits = Limits {
            max_font_cache_items: Some(100),
            ..Default::default()
        };
        assert!(
            matches!(check_font(&bytes,&limits),Err(FontError::Limit(e)) if e.kind==LimitKind::FontCacheItems)
        );
        let limits = Limits {
            max_font_cache_items: Some(101),
            ..Default::default()
        };
        assert_eq!(check_font(&bytes, &limits), Ok(1));
    }
}
