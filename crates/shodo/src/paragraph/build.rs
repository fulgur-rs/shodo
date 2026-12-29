//! Construction and finalization of retained paragraph data.

use super::*;

mod analysis_cost;
pub(crate) mod compact;
mod paint_reuse;
mod prepared;

use prepared::Input;
pub use prepared::PreparedStyle;

use crate::builder::RawItem;
use crate::limits::ledger::{FrameId, LimitsLedger, ScopeId};

#[cfg(test)]
std::thread_local! {
    static ANALYSIS_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod paint_reuse_tests;

#[cfg(test)]
mod allocation_oracle_tests;
#[cfg(test)]
mod analysis_budget_tests;

/// Context-free work that can be completed before a shaping context is
/// available.
pub(crate) struct BuildAnalysis {
    normal: PreparedBuild,
    alternate: Option<PreparedBuild>,
    alternate_reuses_analysis: bool,
    source_cuts: Option<Vec<std::ops::RangeInclusive<u32>>>,
    rubies: Vec<crate::ruby::builder::RubyInput>,
    normal_frame: FrameId,
    alternate_frame: Option<FrameId>,
    alternate_warnings: Option<WarningSink>,
    warnings: WarningSink,
    edge_template: Option<Arc<ParagraphBuilder>>,
    edge_basis: f32,
}

/// Sanitized input borrowed until whitespace processing has copied the text.
struct Content<'a> {
    style: Input<ParagraphStyle>,
    styles: Input<Vec<InlineStyle>>,
    limits: Limits,
    text: &'a str,
    items: &'a [RawItem],
    first_line_styles: crate::hashing::FastMap<u32, InlineStyle>,
    first_line_edges: crate::hashing::FastMap<u32, crate::node::InlineEdges>,
    warnings: WarningSink,
    offset_mapping: bool,
    line_break_override: Option<Arc<crate::analysis::breaks::OverrideCallback>>,
    rubies: Vec<crate::ruby::builder::RubyInput>,
    ruby_annotation: bool,
    edge_basis: f32,
    edge_template: Option<Arc<ParagraphBuilder>>,
    has_first_line: bool,
}

struct PreparedBuild {
    style: Input<ParagraphStyle>,
    limits: Limits,
    processed: crate::analysis::whitespace::Processed,
    styles: Input<Vec<InlineStyle>>,
    id: u64,
    combine_spans: Vec<crate::analysis::combine::CombineSpan>,
    breaks: crate::analysis::breaks::BreakAnalysis,
    bidi: crate::analysis::bidi::BidiAnalysis,
    used_direction: Direction,
    analysis_cost: analysis_cost::Cost,
}

/// Retain the unresolved input of a paragraph with percentage edges,
/// including those inside ruby annotations, so `Paragraph::with_edge_basis`
/// can resolve it for another basis. A rebuild for some basis already carries
/// the original template.
fn edge_template(b: &ParagraphBuilder) -> Option<Arc<ParagraphBuilder>> {
    b.edge_template.clone().or_else(|| {
        (b.items.iter().any(|item| {
            matches!(
                item,
                RawItem::Open {
                    percents: Some(_),
                    ..
                }
            )
        }) || crate::ruby::prepare::annotations_have_percent_edges(&b.rubies))
        .then(|| Arc::new(b.clone()))
    })
}

fn sanitize_roots(
    style: &mut ParagraphStyle,
    styles: &mut [InlineStyle],
    ruby_annotation: bool,
    warnings: &mut WarningSink,
) {
    let checkpoint = warnings.checkpoint();
    for s in styles.iter_mut() {
        s.font_size = sanitize::font_size(s.font_size, warnings);
        sanitize::style(s, warnings);
    }
    // Ordinary builders start with two copies of the same root. Sanitizing
    // a value always warns, including when the sink suppresses the warning.
    // Ruby annotations import a separate style table.
    if let Some(root) = styles.first() {
        if ruby_annotation || !checkpoint.unchanged(warnings) {
            style.root = root.clone();
        } else {
            debug_assert!(crate::builder::same_inline(root, &style.root));
        }
    }
}

impl ParagraphAnalysis {
    pub(crate) fn from_builder(b: ParagraphBuilder) -> Result<Self, LimitExceeded> {
        let mut ledger = b.new_ledger();
        let state = Paragraph::analyze_with(b, &mut ledger, |state, _| Ok(state))?;
        Ok(Self { state, ledger })
    }

    /// Shape this analysis using the supplied scratch context and font layers.
    pub fn shape(
        self,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        // A build can replace shaping/edge caches used by a retained trial.
        cx.completed = None;
        let Self { state, mut ledger } = self;
        Paragraph::shape_analysis(state, cx, fonts, &mut ledger)
    }
}

impl Paragraph {
    pub(crate) fn from_builder_with_ledger(
        b: ParagraphBuilder,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
        ledger: &mut LimitsLedger,
        parent: ScopeId,
    ) -> Result<Paragraph, LimitExceeded> {
        if let Some(error) = b.error {
            return Err(error);
        }
        let previous = ledger.frame();
        ledger.paragraph(&b.limits, &b.rubies, parent);
        let result = Self::analyze_and_shape(b, cx, fonts, ledger);
        ledger.select_frame(previous);
        result
    }

    pub(crate) fn analyze_and_shape(
        b: ParagraphBuilder,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
        ledger: &mut LimitsLedger,
    ) -> Result<Self, LimitExceeded> {
        Self::analyze_with(b, ledger, |state, ledger| {
            Self::shape_analysis(state, cx, fonts, ledger)
        })
    }

    // Only deferred shaping returns the analysis to the caller.
    fn analyze_with<T>(
        b: ParagraphBuilder,
        ledger: &mut LimitsLedger,
        finish: impl FnOnce(BuildAnalysis, &mut LimitsLedger) -> Result<T, LimitExceeded>,
    ) -> Result<T, LimitExceeded> {
        let edge_template = edge_template(&b);
        let has_first_line = b.has_first_line_overrides() || b.has_ruby_first_line();

        let ParagraphBuilder {
            mut style,
            limits,
            text,
            mut items,
            mut styles,
            first_line_styles,
            mut first_line_edges,
            mut warnings,
            offset_mapping,
            line_break_override,
            rubies,
            ruby_annotation,
            edge_basis,
            ..
        } = b;
        sanitize_roots(&mut style, &mut styles, ruby_annotation, &mut warnings);
        let has_percent_edges =
            sanitize::items(&mut items, &mut first_line_edges, edge_basis, &mut warnings);
        // Percentages that sanitize to zero need no template.
        let edge_template = edge_template.filter(|_| {
            has_percent_edges || crate::ruby::prepare::annotations_have_percent_edges(&rubies)
        });
        Self::analyze_input(
            Content {
                style: Input::Owned(style),
                styles: Input::Owned(styles),
                limits,
                text: &text,
                items: &items,
                first_line_styles,
                first_line_edges,
                warnings,
                offset_mapping,
                line_break_override,
                rubies,
                ruby_annotation,
                edge_basis,
                edge_template,
                has_first_line,
            },
            ledger,
            finish,
        )
    }

    fn analyze_input<T>(
        input: Content<'_>,
        ledger: &mut LimitsLedger,
        finish: impl FnOnce(BuildAnalysis, &mut LimitsLedger) -> Result<T, LimitExceeded>,
    ) -> Result<T, LimitExceeded> {
        let Content {
            style,
            styles,
            limits,
            text,
            items,
            mut first_line_styles,
            first_line_edges,
            mut warnings,
            offset_mapping,
            line_break_override,
            rubies,
            ruby_annotation,
            edge_basis,
            edge_template,
            has_first_line,
        } = input;
        let normal_frame = ledger.frame();
        let id = NEXT_PARAGRAPH_ID.fetch_add(1, Ordering::Relaxed);
        ledger.check_style_sets(has_first_line)?;
        ledger.check(
            LimitKind::Styles,
            styles.len() as u64 * if has_first_line { 2 } else { 1 },
        )?;
        let normal_bytes = crate::style::memory::paragraph(&style)
            .saturating_add(crate::style::memory::styles(styles.iter()));
        let alternate_sizes = has_first_line.then(|| {
            let first = style.first_line.as_ref().unwrap_or(&style.root);
            styles
                .iter()
                .enumerate()
                .map(|(i, original)| match first_line_styles.get(&(i as u32)) {
                    Some(resolved) => {
                        crate::style::memory::alternate(original, &style.root, resolved, false)
                    }
                    None => crate::style::memory::alternate(original, &style.root, first, true),
                })
                .collect::<Vec<_>>()
        });
        let alternate_bytes = alternate_sizes.as_ref().map_or(0, |sizes| {
            sizes
                .iter()
                .copied()
                .fold(0u64, u64::saturating_add)
                .saturating_add(sizes[0]) // alternate ParagraphStyle root
        });
        let style_bytes = normal_bytes.saturating_add(alternate_bytes);
        ledger.check(LimitKind::StyleBytes, style_bytes)?;
        ledger.check_style_bytes(&styles, alternate_sizes.as_deref())?;
        let alternate_styles = has_first_line.then(|| {
            let first = style.first_line.as_ref().unwrap_or(&style.root);
            styles
                .iter()
                .enumerate()
                .map(
                    |(index, original)| match first_line_styles.remove(&(index as u32)) {
                        Some(resolved) => resolved_first_line_style(original, &resolved),
                        None => first_line_style(original, &style.root, first),
                    },
                )
                .collect::<Vec<_>>()
        });
        ledger.charge(LimitKind::Styles, styles.len() as u64)?;
        ledger.charge(LimitKind::StyleBytes, normal_bytes)?;
        ledger.start_pass(false)?;
        let normal_warnings = warnings.checkpoint();
        let normal_checkpoint = alternate_styles.as_ref().map(|_| ledger.capture());
        let mut analysis_cost = analysis_cost::Cost::new();
        analysis_cost.raw(text, items, ledger)?;
        let input = crate::analysis::whitespace::ProcessInput {
            raw_text: text,
            raw: items,
            first_line_edges: None,
            styles: &styles,
            with_mapping: offset_mapping,
            limits: &limits,
            annotation: ruby_annotation,
        };
        let shared_flags = alternate_styles
            .as_ref()
            .map(|_| crate::analysis::whitespace::prepare_whitespace_flags(&input));
        let processed = match shared_flags.as_deref() {
            Some(flags) => {
                crate::analysis::whitespace::process_input_with_flags(input, flags, ledger)
            }
            None => crate::analysis::whitespace::process_input(input, ledger),
        }?;
        let source_cuts = if alternate_styles.is_some() {
            ledger.record_replay(false);
            let result = analysis_cost.source_cuts(&processed, ledger);
            ledger.record_replay(true);
            result?;
            Some(crate::analysis::breaks::source_cursor_ranges(&processed))
        } else {
            None
        };
        analysis_cost.transform(&processed, &styles, style.writing_mode, ledger)?;
        let mut processed = transform_input(
            processed,
            &styles,
            &limits,
            &mut warnings,
            style.writing_mode,
            ledger,
        )?;
        if alternate_styles.is_none() {
            processed.source_spans = Vec::new();
        }
        let bidi_plan = analysis_cost.analysis(
            &processed,
            &styles,
            &style,
            alternate_styles.is_some(),
            ledger,
        )?;
        let normal = analyze_data(
            style,
            limits.clone(),
            processed,
            styles,
            id,
            &mut warnings,
            true,
            line_break_override.as_deref(),
            analysis_cost,
            bidi_plan,
        );
        let normal_reservations = normal_checkpoint.map(|checkpoint| ledger.captured(checkpoint));

        let mut alternate_warnings = None;
        let mut alternate_reuses_analysis = false;
        let (alternate, alternate_frame) = if let Some(mut alternate_styles) = alternate_styles {
            let normal_reservations =
                normal_reservations.expect("alternate analysis captures normal reservations");
            let mut deferred_warnings = WarningSink::new(warnings.remaining_limit());
            for s in &mut alternate_styles {
                s.font_size = sanitize::font_size(s.font_size, &mut deferred_warnings);
                sanitize::style(s, &mut deferred_warnings);
            }
            let alternate_style = ParagraphStyle {
                root: alternate_styles[0].clone(),
                first_line: None,
                ..*normal.style
            };
            let alternate_style_bytes = crate::style::memory::paragraph(&alternate_style)
                .saturating_add(crate::style::memory::styles(&alternate_styles));
            ledger.charge(LimitKind::Styles, alternate_styles.len() as u64)?;
            ledger.charge(LimitKind::StyleBytes, alternate_style_bytes)?;
            let alternate_frame = ledger.alternate_frame();
            ledger.start_pass(true)?;
            let flags = shared_flags
                .as_deref()
                .expect("alternate pass prepares shared whitespace flags");
            // Other first-line edges change the analysis of the boxes.
            alternate_reuses_analysis = paint_reuse::enabled()
                && first_line_edges.is_empty()
                && line_break_override.is_none()
                && normal_warnings.unchanged(&warnings)
                && paint_reuse::styles_match(&normal.styles, &alternate_styles)
                && ledger.can_commit(&normal_reservations);
            let alternate = if alternate_reuses_analysis {
                ledger.commit(normal_reservations)?;
                ledger.clone_item_owners(normal_frame);
                PreparedBuild {
                    style: Input::Owned(alternate_style),
                    limits: limits.clone(),
                    processed: normal.processed.clone(),
                    styles: Input::Owned(alternate_styles),
                    id,
                    combine_spans: normal.combine_spans.clone(),
                    breaks: normal.breaks.clone(),
                    bidi: normal.bidi.clone(),
                    used_direction: normal.used_direction,
                    analysis_cost: normal.analysis_cost.replayed(),
                }
            } else {
                let mut analysis_cost = analysis_cost::Cost::new();
                analysis_cost.raw(text, items, ledger)?;
                let processed = crate::analysis::whitespace::process_input_with_flags(
                    crate::analysis::whitespace::ProcessInput {
                        raw_text: text,
                        raw: items,
                        first_line_edges: Some(&first_line_edges),
                        styles: &normal.styles,
                        with_mapping: offset_mapping,
                        limits: &limits,
                        annotation: ruby_annotation,
                    },
                    flags,
                    ledger,
                )?;
                analysis_cost.transform(
                    &processed,
                    &alternate_styles,
                    normal.style.writing_mode,
                    ledger,
                )?;
                let processed = transform_input(
                    processed,
                    &alternate_styles,
                    &limits,
                    &mut deferred_warnings,
                    normal.style.writing_mode,
                    ledger,
                )?;
                let bidi_plan = analysis_cost.analysis(
                    &processed,
                    &alternate_styles,
                    &alternate_style,
                    true,
                    ledger,
                )?;
                analyze_data(
                    Input::Owned(alternate_style),
                    limits.clone(),
                    processed,
                    Input::Owned(alternate_styles),
                    id,
                    &mut deferred_warnings,
                    false,
                    line_break_override.as_deref(),
                    analysis_cost,
                    bidi_plan,
                )
            };
            alternate_warnings = Some(deferred_warnings);
            (Some(alternate), Some(alternate_frame))
        } else {
            (None, None)
        };
        let state = BuildAnalysis {
            normal,
            alternate,
            alternate_reuses_analysis,
            source_cuts,
            rubies,
            normal_frame,
            alternate_frame,
            alternate_warnings,
            warnings,
            edge_template,
            edge_basis,
        };
        finish(state, ledger)
    }

    fn shape_analysis(
        analysis: BuildAnalysis,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
        ledger: &mut LimitsLedger,
    ) -> Result<Paragraph, LimitExceeded> {
        let BuildAnalysis {
            normal,
            alternate,
            alternate_reuses_analysis,
            source_cuts,
            rubies,
            normal_frame,
            alternate_frame,
            alternate_warnings,
            mut warnings,
            edge_template,
            edge_basis,
        } = analysis;
        ledger.select_frame(normal_frame);
        let mut sat = Saturation::default();
        let shape_warning_start = warnings.checkpoint();
        let shape_checkpoint = alternate.as_ref().map(|_| ledger.capture());
        let mut data = build_data(normal, cx, fonts, &mut warnings, &mut sat, ledger, None)?;
        let shape_reservations = shape_checkpoint.map(|checkpoint| ledger.captured(checkpoint));
        let shape_warning_clean = shape_warning_start.unchanged(&warnings);
        if let Some(alternate) = alternate {
            let shape_reservations =
                shape_reservations.expect("alternate shaping captures normal reservations");
            ledger.select_frame(alternate_frame.expect("first-line analysis has owner frame"));
            warnings.append(alternate_warnings.expect("first-line analysis has deferred warnings"));
            let reusable_shape = (alternate_reuses_analysis
                && shape_warning_clean
                && sat.is_clean()
                && ledger.trials_fit(normal_frame)
                && ledger.can_commit(&shape_reservations))
            .then_some(&data);
            if reusable_shape.is_some() {
                ledger.commit(shape_reservations)?;
            }
            let mut alternate = build_data(
                alternate,
                cx,
                fonts,
                &mut warnings,
                &mut sat,
                ledger,
                reusable_shape,
            )?;
            let cuts = first_line_cuts(&data, &alternate);
            finalize_data(&mut data, Some(&cuts), cx, &mut warnings, &mut sat);
            finalize_data(&mut alternate, None, cx, &mut warnings, &mut sat);
            let mut normal_search = 0;
            let mut normal_cursors: Vec<_> = alternate
                .units
                .iter()
                .map(|u| {
                    normal_cursor(
                        &data,
                        &alternate,
                        u,
                        source_cuts.as_ref().unwrap(),
                        &mut normal_search,
                    )
                })
                .collect();
            normal_cursors.push(Some(data.units.len() as u32));
            for i in 0..alternate.units.len() {
                if normal_cursors[i + 1].is_some() {
                    continue;
                }
                let class = alternate.units[i].break_after;
                let min_content = alternate.units[i].emergency_min_content;
                alternate.units[i].break_after = crate::analysis::units::BreakClass::Prohibited;
                alternate.units[i].emergency_min_content = false;
                if matches!(
                    class,
                    crate::analysis::units::BreakClass::Allowed
                        | crate::analysis::units::BreakClass::Emergency
                        | crate::analysis::units::BreakClass::Fallback
                ) {
                    // Preserve the transformed opportunity beyond markers
                    // inside a source grapheme whose trailing scalar was consumed.
                    for j in i + 1..alternate.units.len() {
                        use crate::analysis::units::UnitKind;
                        if !matches!(
                            alternate.units[j].kind,
                            UnitKind::Float { .. }
                                | UnitKind::Absolute { .. }
                                | UnitKind::Open { .. }
                                | UnitKind::Close { .. }
                                | UnitKind::BidiControl
                        ) {
                            break;
                        }
                        if normal_cursors[j + 1].is_some() {
                            if alternate.units[j].break_after
                                == crate::analysis::units::BreakClass::Prohibited
                            {
                                alternate.units[j].break_after = class;
                                alternate.units[j].emergency_min_content = min_content;
                            }
                            break;
                        }
                    }
                }
            }
            data.source_spans = Vec::new();
            alternate.source_spans = Vec::new();
            data.first_line = Some(FirstLineData {
                data: Arc::new(alternate),
                intrinsic_geometry_reused: alternate_reuses_analysis,
                intrinsic_single_pass_safe: false,
                alternate_cursors: normal_cursors
                    .iter()
                    .enumerate()
                    .filter_map(|(i, u)| u.map(|u| (u, i as u32)))
                    .collect(),
                normal_cursors,
            });
        } else {
            data.source_spans = Vec::new();
            finalize_data(&mut data, None, cx, &mut warnings, &mut sat);
        }
        ledger.select_frame(normal_frame);
        crate::ruby::prepare::prepare(&mut data, &rubies, cx, fonts, ledger, edge_basis)?;
        crate::line::prepare_hyphen_ends(&mut data);
        if let Some(first) = &mut data.first_line {
            let alternate = Arc::get_mut(&mut first.data)
                .expect("new first-line data has one owner before publication");
            ledger.select_frame(alternate_frame.expect("first-line analysis has owner frame"));
            crate::ruby::prepare::prepare_alternate(
                alternate,
                &rubies,
                &data.ruby,
                ledger,
                &first.normal_cursors,
            )?;
            crate::line::prepare_hyphen_ends(alternate);
            ledger.select_frame(normal_frame);
        }
        let intrinsic_single_pass_safe = data.first_line.as_ref().is_some_and(|first| {
            first.intrinsic_geometry_reused
                && crate::line::intrinsic::single_pass_safe(
                    &data,
                    first,
                    &crate::style::LineOptions::default(),
                )
        });
        if let Some(first) = &mut data.first_line {
            first.intrinsic_single_pass_safe = intrinsic_single_pass_safe;
        }
        warnings.record_saturation(&sat);
        data.warnings = warnings.take();
        data.edge_basis = if edge_template.is_some() {
            edge_basis
        } else {
            0.0
        };
        // A ruby annotation exposes its first-line dataset as its paragraph
        // on the first line, so that dataset carries the same metadata.
        if let Some(first) = &mut data.first_line {
            let alternate = Arc::get_mut(&mut first.data)
                .expect("new first-line data has one owner before publication");
            alternate.edge_basis = data.edge_basis;
            alternate.edge_template = edge_template.clone();
        }
        data.edge_template = edge_template;
        data.release_spare_capacity();
        Ok(Paragraph::from_full(Arc::new(data)))
    }
}

#[allow(clippy::too_many_arguments)]
fn analyze_data(
    style: Input<ParagraphStyle>,
    limits: Limits,
    processed: crate::analysis::whitespace::Processed,
    styles: Input<Vec<InlineStyle>>,
    id: u64,
    warnings: &mut WarningSink,
    report_combine_rejections: bool,
    line_break_override: Option<&crate::analysis::breaks::OverrideCallback>,
    analysis_cost: analysis_cost::Cost,
    bidi_plan: crate::analysis::bidi::BidiPlan,
) -> PreparedBuild {
    #[cfg(test)]
    ANALYSIS_PASSES.with(|count| count.set(count.get() + 1));
    let (combine_spans, combine_rejected) = crate::analysis::combine::prepare_with_rejections(
        &processed.text,
        &processed.items,
        &styles,
        style.writing_mode,
    );
    // First-line builds the same combine scopes twice with alternate paint
    // and shaping styles. Report each rejected boundary only on the normal
    // pass, so a duplicate does not consume the caller's warning budget.
    if report_combine_rejections {
        for range in combine_rejected {
            warnings.push_lazy(crate::limits::WarningKind::Unsupported, || {
                format!(
                    "text-combine-upright: all was not applied to processed text bytes {}..{}: \
                     a box boundary separates it from an adjacent candidate in the same combine \
                     scope, so it is laid out as normal text",
                    range.start, range.end
                )
            });
        }
    }
    let mut breaks = crate::analysis::breaks::analyze_breaks(&processed, &styles, warnings);
    for opportunity in &mut breaks.opportunities {
        let index = combine_spans.partition_point(|span| span.text.end <= opportunity.offset);
        if let Some(span) = combine_spans.get(index)
            && span.text.start < opportunity.offset
        {
            opportunity.class = crate::analysis::units::BreakClass::Prohibited;
            opportunity.min_content = false;
        }
    }
    if let Some(callback) = line_break_override {
        breaks.apply_override(&processed, &styles, &combine_spans, callback);
    }
    let used_direction = crate::analysis::bidi::used_root_direction(&style, &styles[0]);
    let bidi_text = crate::analysis::bidi::upright_analysis_text(
        &processed,
        &styles,
        style.writing_mode,
        &combine_spans,
    );
    // Upright substitution can change the strong direction of the text.
    let bidi_plan = match bidi_text.as_deref() {
        Some(text) => crate::analysis::bidi::plan(text, &style, &styles, used_direction),
        None => bidi_plan,
    };
    let bidi = analyze_bidi(
        bidi_text.as_deref().unwrap_or(&processed.text),
        &style,
        bidi_plan,
        used_direction,
    );

    PreparedBuild {
        style,
        limits,
        processed,
        styles,
        id,
        combine_spans,
        breaks,
        bidi,
        used_direction,
        analysis_cost,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_data(
    prepared: PreparedBuild,
    cx: &mut crate::LayoutContext,
    fonts: &FontCollection,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
    ledger: &mut LimitsLedger,
    reusable_shape: Option<&ParagraphData>,
) -> Result<ParagraphData, LimitExceeded> {
    let PreparedBuild {
        style,
        limits,
        processed,
        styles,
        id,
        combine_spans,
        breaks,
        bidi,
        used_direction,
        analysis_cost: _,
    } = prepared;
    // Only combined text can start reversible width trials. Ordinary
    // shaping has no use for a snapshot of each ancestor's glyph count.
    if !combine_spans.is_empty() {
        ledger.begin_shaping_trials();
    }
    let (shape_items_input, glyphs, runs, shape_features) = if let Some(normal) = reusable_shape {
        (
            normal.shape_items.clone(),
            normal.glyphs.clone(),
            normal.runs.clone(),
            normal.shape_features.clone(),
        )
    } else {
        let mut shape_items_input = crate::analysis::itemize::itemize(
            &processed,
            &styles,
            &bidi,
            &breaks,
            fonts,
            style.writing_mode,
            &combine_spans,
            &limits,
            ledger,
        )?;
        #[cfg(test)]
        let reference_shape = if matches!(
            crate::shape::combined_width_probe_mode_for_test(),
            crate::shape::CombinedWidthProbeMode::CloneReference
                | crate::shape::CombinedWidthProbeMode::FeatureView
        ) {
            crate::shape::select_combined_widths(
                cx,
                &mut shape_items_input,
                &styles,
                fonts,
                style.writing_mode,
                &limits,
            );
            let features = crate::shape::FeatureSets::new(&shape_items_input, &styles);
            let (glyphs, runs) = shape_items_env(
                cx,
                &shape_items_input,
                &crate::shape::ShapeEnv {
                    styles: &styles,
                    fonts,
                    mode: style.writing_mode,
                    limits: &limits,
                    feature_sets: &features,
                },
                warnings,
                sat,
                ledger,
            )?;
            Some((glyphs, runs, features))
        } else {
            None
        };
        #[cfg(not(test))]
        let reference_shape = None;
        let (glyphs, runs, shape_features) = if let Some(reference) = reference_shape {
            reference
        } else {
            let mut features = crate::shape::FeatureSets::new(&shape_items_input, &styles);
            let (glyphs, runs) = crate::shape::shape_items_with_combined_width_reuse(
                cx,
                &mut shape_items_input,
                &styles,
                fonts,
                style.writing_mode,
                &limits,
                warnings,
                sat,
                ledger,
                &mut features,
            )?;
            (glyphs, runs, features)
        };
        (shape_items_input, glyphs, runs, shape_features)
    };
    let base_level = u8::from(used_direction == Direction::Rtl);
    let style_metrics = crate::line::font_metrics::resolve_styles_memo(
        &mut cx.style_metrics,
        fonts,
        &styles,
        warnings,
    );
    let root_upright = style.writing_mode.is_upright(styles[0].text_orientation);
    let root_font_extents = style_metrics[0].ascent_descent(root_upright);
    let root_line_extents = crate::line::metrics::extents(
        &styles[0],
        style_metrics[0].metrics,
        style_metrics[0].vertical_metrics,
        root_upright,
    );
    let combine_geometry = crate::analysis::combine::geometry(
        &processed.text,
        &processed.items,
        &styles,
        &combine_spans,
        &glyphs,
        &runs,
        fonts,
        &style_metrics,
        sat,
    );
    // Reserve the retained decoration summaries before allocating inline boxes.
    let summary_bytes = |item: &crate::analysis::Item| {
        if !matches!(item.kind, crate::analysis::ItemKind::OpenInline { .. }) {
            return 0;
        }
        let clone = styles[item.style as usize].box_decoration_break
            == crate::style::BoxDecorationBreak::Clone;
        8 + u64::from(clone)
            * std::mem::size_of::<[crate::line::decoration::CloneWidth; 2]>() as u64
    };
    // Alternate datasets rebuild these summaries even when shaping is reused.
    // Do not replay this reservation as part of the captured shaping costs.
    ledger.record_replay(false);
    let summary_reservation = (|| {
        ledger.charge(
            crate::limits::LimitKind::AnalysisBytes,
            processed
                .items
                .iter()
                .fold(0u64, |sum, item| sum.saturating_add(summary_bytes(item))),
        )?;
        for (index, item) in processed.items.iter().enumerate() {
            ledger.analysis_item(index, summary_bytes(item))?;
        }
        Ok::<_, LimitExceeded>(())
    })();
    ledger.record_replay(true);
    summary_reservation?;
    let UnitList {
        mut units,
        mut boxes,
    } = build_units(
        &processed.text,
        &processed.items,
        &runs,
        &glyphs,
        &bidi.levels,
        base_level,
        &breaks,
    );
    // Both datasets rebuild struts, even when they share shaping.
    ledger.record_replay(false);
    let block_struts = block_struts(
        &processed.items,
        &styles,
        &style_metrics,
        (root_line_extents, root_font_extents),
        &style,
        ledger,
    );
    ledger.record_replay(true);
    let block_struts = block_struts?;
    let clone_widths =
        crate::line::decoration::prepare_widths(&mut boxes, &units, &styles, |item| {
            ledger.item(item, crate::limits::LimitKind::DecorationWork, 1)
        })?;
    // Both datasets admit their own fragments even when shaping is shared.
    ledger.record_replay(false);
    let fragments =
        crate::line::decoration::admit_fragments(&boxes, &units, base_level, &styles, ledger);
    ledger.record_replay(true);
    fragments?;
    for unit in &mut units {
        let index = combine_spans.partition_point(|span| span.text.end <= unit.text.start);
        if let Some(span) = combine_spans.get(index)
            && span.text.start <= unit.text.start
        {
            if matches!(
                unit.kind,
                crate::analysis::units::UnitKind::Cluster { .. }
                    | crate::analysis::units::UnitKind::Tab
            ) {
                unit.combine = Some(index as u32);
                unit.level = bidi.levels[span.text.start as usize];
            }
            if unit.text.end < span.text.end {
                unit.break_after = crate::analysis::units::BreakClass::Prohibited;
                unit.emergency_min_content = false;
            }
        }
    }
    let mut baselines = HashMap::new();
    for item in &processed.items {
        if let ItemKind::Atomic { parent_style, .. } = item.kind
            && let Some(node) = item.node
        {
            baselines.entry(node).or_insert_with(|| {
                baseline_kind(style.writing_mode, &styles[parent_style as usize])
            });
        }
    }
    let (style, styles) = match (style, styles) {
        (Input::Owned(style), Input::Owned(styles)) => cx.paragraph_inputs.styles(style, styles),
        (Input::Shared(style), Input::Shared(styles)) => (style, styles),
        _ => unreachable!("root and table always travel together"),
    };
    let data = Shaped {
        source_spans: processed.source_spans,
        id,
        style,
        limits: cx.paragraph_inputs.limits(&limits),
        text: processed.text,
        items: processed.items,
        styles,
        combine_spans,
        combine_geometry,
        style_metrics,
        root_font_extents,
        root_line_extents,
        block_struts,
        glyphs,
        runs,
        shape_items: shape_items_input,
        shape_features,
        breaks,
        units,
        boxes,
        clone_widths,
        base_level,
        bidi_paragraphs: bidi.paragraphs,
        mapping: processed.mapping,
        fonts: fonts.clone(),
        generations: fonts.generations(),
        font_layer: fonts.layer_handle(),
        baselines,
    }
    .into_data();
    Ok(data)
}

/// Inputs to finalization, whether produced by the analyzer or restored
/// from a compact paragraph. Keep the empty indexes, counters and other
/// defaults in one place.
struct Shaped {
    source_spans: Vec<crate::mapping::TransformSpan>,
    id: u64,
    style: Arc<ParagraphStyle>,
    limits: Arc<Limits>,
    text: String,
    items: Vec<Item>,
    styles: Arc<Vec<InlineStyle>>,
    combine_spans: Vec<crate::analysis::combine::CombineSpan>,
    combine_geometry: crate::analysis::combine::Geometry,
    style_metrics: Vec<crate::line::font_metrics::StyleMetrics>,
    root_font_extents: (f32, f32),
    root_line_extents: (f32, f32),
    block_struts: Vec<BlockStrut>,
    glyphs: GlyphStore,
    runs: Vec<ShapedRun>,
    shape_items: Vec<crate::analysis::itemize::ShapeItem>,
    shape_features: crate::shape::FeatureSets,
    breaks: crate::analysis::breaks::BreakAnalysis,
    units: Vec<Unit>,
    boxes: Vec<InlineBoxInfo>,
    clone_widths: Vec<[crate::line::decoration::CloneWidth; 2]>,
    base_level: u8,
    bidi_paragraphs: Vec<BidiParagraph>,
    mapping: Option<OffsetMapping>,
    fonts: FontCollection,
    generations: (u64, Option<u64>),
    font_layer: WeakFontLayer,
    baselines: HashMap<NodeId, BaselineKind>,
}

impl Shaped {
    #[inline]
    fn into_data(self) -> ParagraphData {
        ParagraphData {
            ruby: Default::default(),
            #[cfg(test)]
            spacing_setup_visits: Default::default(),
            #[cfg(test)]
            baseline_queries: Default::default(),
            #[cfg(test)]
            cluster_queries: Default::default(),
            #[cfg(test)]
            cursor_queries: Default::default(),
            #[cfg(test)]
            window_queries: Default::default(),
            #[cfg(test)]
            edge_shape_calls: Default::default(),
            #[cfg(test)]
            edge_shape_bytes: Default::default(),
            first_line: None,
            edge_template: None,
            edge_basis: 0.0,
            source_spans: self.source_spans,
            id: self.id,
            style: self.style,
            limits: self.limits,
            text: self.text,
            items: self.items,
            styles: self.styles,
            combine_spans: self.combine_spans,
            combine_geometry: self.combine_geometry,
            style_metrics: self.style_metrics,
            root_font_extents: self.root_font_extents,
            root_line_extents: self.root_line_extents,
            block_struts: self.block_struts,
            autospace_spaces: Vec::new(),
            unit_spacing: Vec::new(),
            spacing_summaries: Default::default(),
            width_index: None,
            punctuation: Vec::new(),
            last_content_unit: None,
            internal_autospace_gaps: Vec::new(),
            needs_spacing: true,
            spacing_tree: Default::default(),
            glyphs: self.glyphs,
            separate_clusters: Vec::new(),
            glyph_clusters: Vec::new(),
            selectable_clusters: Vec::new(),
            shaping_barriers: Vec::new(),
            floats: Vec::new(),
            runs: self.runs,
            shape_items: self.shape_items,
            shape_features: self.shape_features,
            breaks: self.breaks,
            units: self.units,
            boxes: self.boxes,
            clone_widths: self.clone_widths,
            base_level: self.base_level,
            bidi_paragraphs: self.bidi_paragraphs,
            mapping: self.mapping,
            fonts: self.fonts,
            generations: self.generations,
            font_layer: self.font_layer,
            warnings: Vec::new(),
            baselines: self.baselines,
        }
    }
}

/// Normal-set grapheme cuts where a first line built from `alternate` can
/// end: every alternate unit boundary and soft break opportunity, mapped
/// through source positions. Other graphemes inside a normal ligature never
/// receive an alternate cursor, so slicing there would only add edge work.
fn first_line_cuts(normal: &ParagraphData, alternate: &ParagraphData) -> Vec<u32> {
    use crate::analysis::units::BreakClass;
    use crate::mapping::TransformSpan;
    let boundaries = alternate
        .units
        .iter()
        .flat_map(|u| [u.text.start, u.text.end])
        .chain(
            alternate
                .breaks
                .opportunities
                .iter()
                .filter(|o| o.class != BreakClass::Prohibited)
                .map(|o| o.offset),
        );
    let mut cuts: Vec<u32> = boundaries
        .map(|offset| {
            let source = TransformSpan::source_position(&alternate.source_spans, offset);
            TransformSpan::map_position(&normal.source_spans, source)
        })
        .filter(|cut| normal.breaks.graphemes.binary_search(cut).is_ok())
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

fn finalize_data(
    data: &mut ParagraphData,
    first_line_cuts: Option<&[u32]>,
    cx: &mut crate::LayoutContext,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
) {
    data.spacing_tree = crate::line::autospace::Tree::build(data);
    crate::line::autospace::initialize(data, warnings);
    let counts = crate::line::reshape::initialize_slices(data, first_line_cuts, cx, warnings, sat);
    // Slicing an earlier cluster can shift every later composition. Assign
    // ranges and the single external advance in the final unit coordinates.
    if !data.combine_spans.is_empty() {
        for (i, unit) in data.units.iter_mut().enumerate() {
            if let Some(index) = unit.combine {
                let span = &mut data.combine_spans[index as usize];
                if span.units.is_empty() {
                    span.units.start = i;
                }
                span.units.end = i + 1;
                unit.slice_advance = crate::geometry::LayoutUnit::ZERO;
            }
        }
        for span in &data.combine_spans {
            if !span.units.is_empty() {
                data.units[span.units.end - 1].slice_advance =
                    crate::geometry::LayoutUnit::from_f32_round(span.em, sat);
            }
        }
    }
    data.punctuation = crate::line::punctuation::build(data, sat, &mut cx.punctuation_geometry);
    (
        data.unit_spacing,
        data.spacing_summaries,
        data.internal_autospace_gaps,
    ) = crate::line::spacing::build(data, sat);
    data.last_content_unit = crate::line::spacing::last_content(data);
    data.needs_spacing = crate::line::spacing::needed(data);
    let split = counts.shaping != counts.selectable;
    let mut separate_clusters = if split {
        Vec::with_capacity(counts.shaping)
    } else {
        Vec::new()
    };
    let mut glyph_clusters = vec![0; data.glyphs.len()];
    let mut floats = Vec::new();
    let mut selectable_clusters = Vec::with_capacity(counts.selectable);
    let mut shaping_barriers = Vec::new();
    for i in 0..data.units.len() {
        // Reshaping can split clusters. Classify the resulting slices once
        // before preparing the width index and scanning candidate lines.
        data.units[i].trailing_space = crate::line::classify_trailing_space(data, i);
        let u = &data.units[i];
        match &u.kind {
            crate::analysis::units::UnitKind::Cluster { glyphs, .. } => {
                // Every slice is selectable. Only the first slice of a
                // shared cluster maps its glyphs to a shaping index.
                if !split
                    || u.shared_cluster
                        .as_ref()
                        .is_none_or(|shared| shared.units.start == i)
                {
                    let cluster = if split {
                        separate_clusters.push(i as u32);
                        separate_clusters.len() - 1
                    } else {
                        selectable_clusters.len()
                    };
                    glyph_clusters[glyphs.start as usize..glyphs.end as usize].fill(cluster as u32);
                }
                selectable_clusters.push(i as u32);
            }
            crate::analysis::units::UnitKind::Float { node, .. } => floats.push((i as u32, *node)),
            crate::analysis::units::UnitKind::Atomic { .. }
            | crate::analysis::units::UnitKind::ForcedBreak
            | crate::analysis::units::UnitKind::BlockInInline { .. }
            | crate::analysis::units::UnitKind::Tab
            | crate::analysis::units::UnitKind::BidiControl => shaping_barriers.push(i as u32),
            crate::analysis::units::UnitKind::Open { box_index }
            | crate::analysis::units::UnitKind::Close { box_index } => {
                let b = &data.boxes[*box_index as usize];
                let start = matches!(u.kind, crate::analysis::units::UnitKind::Open { .. });
                if crate::analysis::itemize::inline_boundary_breaks_shaping(
                    &data.styles[b.style as usize],
                    &b.edges,
                    b.percent_sides,
                    start,
                ) {
                    shaping_barriers.push(i as u32);
                }
            }
            _ => {}
        }
    }
    debug_assert_eq!(selectable_clusters.len(), counts.selectable);
    data.shaping_barriers = shaping_barriers;
    data.separate_clusters = separate_clusters;
    data.selectable_clusters = selectable_clusters;
    debug_assert_eq!(data.shaping_clusters().len(), counts.shaping);
    data.glyph_clusters = glyph_clusters;
    data.floats = floats;
    crate::line::range::prepare(data, cx);
}

fn normal_cursor(
    normal: &ParagraphData,
    alternate: &ParagraphData,
    u: &Unit,
    source_cuts: &[std::ops::RangeInclusive<u32>],
    search: &mut usize,
) -> Option<u32> {
    use crate::analysis::units::UnitKind;
    use crate::mapping::TransformSpan;
    let source = TransformSpan::source_position(&alternate.source_spans, u.text.start);
    let cut = source_cuts.partition_point(|cut| *cut.end() < source);
    if !source_cuts
        .get(cut)
        .is_some_and(|cut| cut.contains(&source))
    {
        return None;
    }
    if TransformSpan::map_position(&alternate.source_spans, source) != u.text.start {
        return None;
    }
    let pos = TransformSpan::map_position(&normal.source_spans, source);
    if TransformSpan::source_position(&normal.source_spans, pos) != source {
        return None;
    }
    // Both sets preserve source/item order. Exact mapped cuts are monotone,
    // including empty markers sharing a source offset, so never restart a group.
    while let Some(n) = normal.units.get(*search) {
        #[cfg(test)]
        normal.cursor_queries.fetch_add(1, Ordering::Relaxed);
        if n.text.start > pos {
            return None;
        }
        if n.text.start == pos
            && match (&n.kind, &u.kind) {
                (UnitKind::Cluster { .. }, UnitKind::Cluster { .. }) => true,
                _ => {
                    n.item == u.item
                        && std::mem::discriminant(&n.kind) == std::mem::discriminant(&u.kind)
                }
            }
        {
            return Some(*search as u32);
        }
        *search += 1;
    }
    None
}

/// The dominant baseline of a parent inline box (CSS Writing Modes 4 §4.2):
/// central in vertical typographic modes unless the text is set sideways.
fn baseline_kind(writing_mode: WritingMode, parent: &InlineStyle) -> BaselineKind {
    if writing_mode.is_upright(parent.text_orientation) {
        BaselineKind::Central
    } else {
        BaselineKind::Alphabetic
    }
}

/// The struts that block-level boxes pushed with their own strut set for the
/// lines after them. Only changes of strut are recorded, so a paragraph whose
/// block-level boxes all keep the root strut records none.
fn block_struts(
    items: &[crate::analysis::Item],
    styles: &[InlineStyle],
    style_metrics: &[crate::line::font_metrics::StyleMetrics],
    root: ((f32, f32), (f32, f32)),
    style: &ParagraphStyle,
    ledger: &mut LimitsLedger,
) -> Result<Vec<BlockStrut>, LimitExceeded> {
    let mut struts = Vec::new();
    let mut current = None;
    for (index, item) in items.iter().enumerate() {
        let crate::analysis::ItemKind::BlockInInline { strut, .. } = item.kind else {
            continue;
        };
        if strut == current {
            continue;
        }
        ledger.item(
            index,
            crate::limits::LimitKind::AnalysisBytes,
            std::mem::size_of::<BlockStrut>() as u64,
        )?;
        current = strut;
        let (line, font) = strut.map_or(root, |s| {
            let s = s as usize;
            let upright = style.writing_mode.is_upright(styles[s].text_orientation);
            (
                crate::line::metrics::extents(
                    &styles[s],
                    style_metrics[s].metrics,
                    style_metrics[s].vertical_metrics,
                    upright,
                ),
                style_metrics[s].ascent_descent(upright),
            )
        });
        struts.push(BlockStrut {
            token: item.text.start,
            line,
            font,
        });
    }
    Ok(struts)
}

#[cfg(test)]
mod tests;
