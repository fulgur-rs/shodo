use super::*;
use crate::node::TextSource;

#[derive(Debug)]
pub(super) enum Input<T> {
    Owned(T),
    Shared(Arc<T>),
}
impl<T> std::ops::Deref for Input<T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Owned(x) => x,
            Self::Shared(x) => x,
        }
    }
}

/// A reusable root style and limits for single text nodes.
///
/// Prepares the font-independent input only. Each call to [Self::build]
/// selects fonts from its own collection, including newly registered faces.
#[derive(Clone, Debug)]
pub struct PreparedStyle {
    style: Arc<ParagraphStyle>,
    styles: Arc<Vec<InlineStyle>>,
    limits: Limits,
    warnings: WarningSink,
    compact: std::sync::OnceLock<Option<compact::Root>>,
}

impl ParagraphBuilder {
    /// Prefer compact storage for a short, single text node.
    ///
    /// This has the same result and limit checks as [Self::build]. It suits
    /// table cells with start, end, left, right or center alignment and
    /// otherwise default line options. Rich content automatically takes
    /// the ordinary path. A ligature can require trying both paths,
    /// and repeated height trials may recompute a compact line. Prefer
    /// [Self::build] for those workloads and [PreparedStyle] when many cells
    /// share a style.
    ///
    /// # Errors
    /// Returns a limit violation during input, analysis or shaping.
    pub fn build_compact(
        mut self,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        if let [
            RawItem::Text {
                source,
                range,
                style: 0,
            },
        ] = self.items.as_slice()
            && (1..=compact::MAX_BYTES).contains(&self.text.len())
            && *range == (0..self.text.len() as u32)
            && self.error.is_none()
            && self.stack.is_empty()
            && self.styles.len() == 1
            && self.line_break_override.is_none()
            && !self.has_first_line_overrides()
            && self.rubies.is_empty()
            && !self.ruby_annotation
            && self.edge_template.is_none()
            && self.edge_basis.to_bits() == 0
        {
            sanitize_roots(&mut self.style, &mut self.styles, false, &mut self.warnings);
            let (style, styles) = cx.paragraph_inputs.styles(self.style, self.styles);
            return PreparedStyle {
                compact: Default::default(),
                style,
                styles,
                limits: self.limits,
                warnings: self.warnings,
            }
            .build_node(*source, &self.text, self.offset_mapping, cx, fonts);
        }
        self.build(cx, fonts)
    }
}

impl PreparedStyle {
    /// Admit and sanitize the root once, preserving its warnings for every build.
    ///
    /// # Errors
    /// Returns the same initial style limit error as [ParagraphBuilder::new].
    pub fn new(style: &ParagraphStyle, limits: &Limits) -> Result<Self, LimitExceeded> {
        let mut b = ParagraphBuilder::new(style, limits);
        if let Some(e) = b.error() {
            return Err(e);
        }
        sanitize_roots(&mut b.style, &mut b.styles, false, &mut b.warnings);
        Ok(Self {
            compact: Default::default(),
            style: Arc::new(b.style),
            styles: Arc::new(b.styles),
            limits: b.limits,
            warnings: b.warnings,
        })
    }

    /// Build a paragraph as if [ParagraphBuilder::push_text] were called once.
    /// The result owns its input. A failure leaves this style reusable.
    ///
    /// # Errors
    /// Returns a limit violation during input, analysis or shaping.
    pub fn build(
        &self,
        source: TextSource,
        text: &str,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        self.build_node(source, text, true, cx, fonts)
    }

    fn build_node(
        &self,
        source: TextSource,
        text: &str,
        offset_mapping: bool,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        cx.completed = None;
        let limit = self
            .limits
            .max_text_bytes
            .unwrap_or(u64::MAX)
            .min(u64::from(u32::MAX));
        Limits::check(Some(limit), LimitKind::TextBytes, text.len() as u64)?;
        let count = usize::from(!text.is_empty());
        Limits::check(self.limits.max_items, LimitKind::Items, count as u64)?;
        if (1..=compact::MAX_BYTES).contains(&text.len())
            && let Some(root) = self
                .compact
                .get_or_init(|| compact::Root::new(&self.style, &self.limits, &self.warnings))
            && let Some(data) = root.build(
                &self.style,
                &self.styles,
                &self.limits,
                source,
                text,
                offset_mapping,
                cx,
                fonts,
            )
        {
            return Ok(Paragraph {
                data: ParagraphRepr::Compact(Arc::new(data)),
            });
        }
        let raw = [RawItem::Text {
            source,
            range: 0..text.len() as u32,
            style: 0,
        }];
        let has_first_line = self.style.first_line.is_some();
        let mut ledger = LimitsLedger::with_bases(&self.limits, &[], has_first_line);
        Paragraph::analyze_input(
            Content {
                style: Input::Shared(self.style.clone()),
                styles: Input::Shared(self.styles.clone()),
                limits: self.limits.clone(),
                text,
                items: &raw[..count],
                first_line_styles: Default::default(),
                first_line_edges: Default::default(),
                warnings: self.warnings.clone(),
                offset_mapping,
                line_break_override: None,
                rubies: Vec::new(),
                ruby_annotation: false,
                edge_basis: 0.0,
                edge_template: None,
                has_first_line,
            },
            &mut ledger,
            |state, ledger| Paragraph::shape_analysis(state, cx, fonts, ledger),
        )
    }
}

#[cfg(test)]
impl PreparedStyle {
    pub(super) fn force_full(&mut self) {
        self.compact = std::sync::OnceLock::from(None);
    }
}
