//! Intrinsic measurement and greedy layout for short horizontal paragraphs.
mod layout;
use super::reshape::EdgeOverlay;
use crate::LayoutContext;
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::{
    IntrinsicSizes,
    compact::{ALLOWED, AUTOSPACE, CompactParagraph, SPACE, UNSAFE_BREAK, UNSAFE_CONCAT},
};
use crate::shape::compact as shape;
use crate::style::{LineOptions, TextAlign};
use std::ops::Range;

/// Only alignment may differ from the defaults. It changes the origin
/// after a break, so intrinsic measurement can ignore it.
pub(super) fn supports_options(options: &LineOptions) -> bool {
    matches!(
        options.text_align,
        TextAlign::Start | TextAlign::End | TextAlign::Left | TextAlign::Right | TextAlign::Center
    ) && *options
        == LineOptions {
            text_align: options.text_align,
            ..LineOptions::default()
        }
}

impl CompactParagraph {
    pub(super) fn intrinsic_sizes(&self, cx: &mut LayoutContext) -> Option<IntrinsicSizes> {
        let mut sat = Saturation::default();
        let min = if !self.has_breaks {
            self.total_advance
        } else {
            let mut min = LayoutUnit::ZERO;
            let mut start = 0;
            let mut word = LayoutUnit::ZERO;
            for i in 0..self.clusters.len() {
                let c = self.cluster(i);
                word = word.add(c.advance, &mut sat);
                if c.flags & ALLOWED != 0 || i + 1 == self.clusters.len() {
                    if self.any_unsafe {
                        word = word.add(self.edge_delta(start..i + 1, cx, &mut sat)?, &mut sat);
                    }
                    if c.flags & SPACE != 0 {
                        word = word.sub(c.advance, &mut sat);
                    }
                    min = min.max(word);
                    start = i + 1;
                    word = LayoutUnit::ZERO;
                } else if c.flags & AUTOSPACE != 0 {
                    word = word.add(self.autospace, &mut sat);
                }
            }
            min
        };
        sat.is_clean().then(|| IntrinsicSizes {
            min_content: min.to_f32(),
            max_content: self.visible_advance.max(min).to_f32(),
        })
    }
}

const UNSAFE: u8 = UNSAFE_BREAK | UNSAFE_CONCAT;
struct Measurement {
    advance: LayoutUnit,
    extend_left: bool,
    extend_right: bool,
}

impl CompactParagraph {
    fn same_run(&self, at: usize) -> bool {
        self.cluster(at - 1).run == self.cluster(at).run
    }

    // As in windows::expand_original: input boundaries are barriers,
    // including when the face and instance happen to match.
    fn expand_edge(&self, line: &Range<usize>, mut r: Range<usize>) -> Range<usize> {
        while r.start > line.start
            && self.same_run(r.start)
            && self.cluster(r.start).flags & UNSAFE != 0
        {
            r.start -= 1;
        }
        while r.end < line.end && self.same_run(r.end) && self.cluster(r.end).flags & UNSAFE != 0 {
            r.end += 1;
        }
        r
    }

    fn edge_delta(
        &self,
        line: Range<usize>,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
    ) -> Option<LayoutUnit> {
        self.edges::<false>(line, cx, sat, &mut Vec::new())
    }

    /// Both queries use exactly the same window growth and budget checks.
    /// Only accepted lines copy glyphs out of the final shaper buffer.
    fn edges<const KEEP: bool>(
        &self,
        line: Range<usize>,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
        overlays: &mut Vec<EdgeOverlay>,
    ) -> Option<LayoutUnit> {
        let (start, end) = (line.start, line.end);
        let first = (start > 0 && self.cluster(start).flags & UNSAFE != 0)
            .then(|| self.expand_edge(&line, start..start + 1));
        let last = (end < self.clusters.len() && self.cluster(end).flags & UNSAFE_BREAK != 0)
            .then(|| self.expand_edge(&line, end - 1..end));
        let (first, last) = match (first, last) {
            (Some(a), Some(b)) if a.end > b.start => (Some(line.clone()), None),
            other => other,
        };
        let mut through = start;
        let mut delta = LayoutUnit::ZERO;
        for r in [first, last].into_iter().flatten() {
            let mut output = shape::Output::default();
            let (range, change) = self.edge(&line, r, cx, sat, KEEP.then_some(&mut output))?;
            if range.start < through {
                // Revalidation joined two initially disjoint windows.
                overlays.clear();
                let (range, d) =
                    self.edge(&line, line.clone(), cx, sat, KEEP.then_some(&mut output))?;
                if KEEP {
                    overlays.push(self.overlay(range, output));
                }
                return Some(d);
            }
            through = range.end;
            if KEEP {
                overlays.push(self.overlay(range, output));
            }
            delta = delta.add(change, sat);
        }
        Some(delta)
    }

    fn overlay(&self, range: Range<usize>, output: shape::Output) -> EdgeOverlay {
        let mut run = self.runs[self.cluster(range.start).run as usize].clone();
        run.glyphs = 0..output.glyphs.len() as u32;
        run.text = self.byte(range.start)..self.byte(range.end);
        EdgeOverlay {
            text: run.text.clone(),
            glyphs: self.glyph_index(range.start)..self.glyph_index(range.end),
            runs: vec![run],
            store: shape::glyph_store(&output.glyphs, &output.offsets),
            hyphen: None,
        }
    }

    /// Revalidate the two joins after shaping just the clipped edge.
    /// A right-side probe must include the *next* whole grapheme.
    fn edge(
        &self,
        line: &Range<usize>,
        mut range: Range<usize>,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
        mut output: Option<&mut shape::Output>,
    ) -> Option<(Range<usize>, LayoutUnit)> {
        loop {
            let mut shaped = self.measure_edge(&range, None, cx, sat, output.as_deref_mut())?;
            if shaped.extend_left && range.start > line.start && self.same_run(range.start) {
                range.start -= 1;
                range = self.expand_edge(line, range);
                continue;
            }
            if range.end < line.end && self.same_run(range.end) {
                let probe = range.start..range.end + 1;
                if self
                    .measure_edge(&probe, Some(self.byte(range.end)), cx, sat, None)?
                    .extend_right
                {
                    range = self.expand_edge(line, probe);
                    continue;
                }
                // The reference charges the selected window a second time
                // even if it is served from cache.
                self.charge(&range, cx)?;
            }
            for i in range.clone() {
                let c = self.cluster(i);
                shaped.advance = shaped.advance.sub(c.advance, sat);
            }
            return Some((range, shaped.advance));
        }
    }

    /// Construction proves the individual window and glyph bounds. On
    /// exhaustion restart the operation on retained glyphs so the warning
    /// and suppression ordering stays identical, including cached retries.
    fn charge(&self, range: &Range<usize>, cx: &mut LayoutContext) -> Option<()> {
        if let Some(max) = self.root.limits.max_reshape_window_bytes {
            let bytes = self.byte(range.end) - self.byte(range.start);
            cx.edge_reshape_spent = cx.edge_reshape_spent.saturating_add(bytes.into());
            if cx.edge_reshape_spent > max.saturating_mul(super::windows::EDGE_RESHAPE_LINE_WINDOWS)
            {
                return None;
            }
        }
        Some(())
    }

    fn measure_edge(
        &self,
        range: &Range<usize>,
        probe: Option<u32>,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
        output: Option<&mut shape::Output>,
    ) -> Option<Measurement> {
        self.charge(range, cx)?;
        let run = &self.runs[self.cluster(range.start).run as usize];
        let bytes = self.byte(range.start)..self.byte(range.end);
        cx.bound_shaping_scratch(&self.root.limits);
        let measurement = crate::shape::compact::shape(
            cx,
            &self.root.fonts,
            run,
            &self.text,
            bytes,
            |buffer, scale| {
                let infos = buffer.glyph_infos();
                // Full storage stable-sorts mixed cluster orders. Never
                // use the shaper's traversal for that uncommon case.
                if infos.windows(2).any(|w| w[0].cluster > w[1].cluster) {
                    return None;
                }
                let extend_left = infos.first()?.unsafe_to_concat();
                let extend_right = probe.is_some_and(|cut| {
                    infos
                        .iter()
                        .find(|info| info.cluster >= cut)
                        .is_none_or(|info| info.unsafe_to_break() || info.unsafe_to_concat())
                });
                let mut advance = LayoutUnit::ZERO;
                for pos in buffer.glyph_positions() {
                    let _ = crate::shape::compact::placement(pos, scale, sat);
                    let width = LayoutUnit::from_f32_round(pos.x_advance as f32 * scale, sat);
                    advance = advance.add(width, sat);
                    if width < LayoutUnit::ZERO || advance.raw() > crate::shape::RUN_PEN_LIMIT {
                        return None;
                    }
                }
                if let Some(output) = output {
                    output.glyphs.clear();
                    output.offsets.clear();
                    output.append(buffer, scale)?;
                }
                Some(Measurement {
                    advance,
                    extend_left,
                    extend_right,
                })
            },
        );
        cx.bound_shaping_scratch(&self.root.limits);
        measurement
    }
}
