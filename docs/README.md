# Documentation

The [project README](../README.md) covers installation, a minimal example,
features, and current limitations. The guides here describe implemented APIs and
their integration contracts. For API reference, run
`cargo doc -p shodo --no-deps --open` from the repository root; add
`--features accesskit` to include the optional adapter.

## Using shodo

| Topic | Guide |
| --- | --- |
| Fonts, incremental layout, output lifetime, limits, and hit testing | [Integration guide](guides/integration.md) |
| Width and processed-grapheme limits for lines | [Character-limited lines](guides/grapheme-limited-lines.md) |
| Exact caller-resolved normal and `::first-line` styles, and `::first-letter` text | [First-line style contract](guides/first-line-style-contract.md) |
| Shared ligatures and Arabic glyph ownership across source nodes | [Shared glyph contract](guides/shared-glyph-contract.md) |
| Line metrics, spacing, source positions, and regression evidence | [Horizontal output contracts](guides/horizontal-layout-contracts.md) |
| Japanese breaks, punctuation spacing, hanging, and justification | [Japanese horizontal layout](guides/japanese-layout.md) |
| Vertical/sideways glyphs and combined text | [Vertical output](guides/vertical-layout.md) |
| Paired readings, coordinated wrapping, source metadata and retained painting | [Ruby layout](guides/ruby.md) |
| Retained colors, underlines, and strike-through | [Text paint](guides/paint-styles.md) |
| Outline painting and caller-sized atomic inlines | [PNG rendering sample](guides/png-render-sample.md) |
| Measuring text and exporting shaped glyphs (font bytes, IDs, positions) to your own renderer | [`glyph_export` example](../crates/shodo/examples/glyph_export.rs) |
| Emoji sequences, font fallback, and caller color drawing | [Emoji layout](guides/emoji.md) |
| Retained text, source anchors, and the optional AccessKit adapter | [Accessibility output](guides/accessibility.md) |
| Caller float placement, withdrawal, and page checkpoints | [Float integration harness](guides/float-integration-harness.md) |

## Developing and validating changes

Read [CONTRIBUTING.md](../CONTRIBUTING.md) for development setup and checks.
Commands in these guides run from the repository root. `docs/dev/` holds
developer-facing verification procedures; the crates behind them are
[`dev/fixtures`](../dev/fixtures/README.md) (data), [`dev/harness`](../dev/harness)
(rendering/snapshot/browser/AccessKit checks), and [`dev/raikiri`](../dev/raikiri)
(raikiri-integration checks).

| Topic | Guide |
| --- | --- |
| Fixed font assets, original test cases, and reproduction | [Development fixtures](../dev/fixtures/README.md) |
| Exact image/geometry checks and intentional baseline updates | [Snapshot tests](dev/snapshot-tests.md) |
| Saved Chrome measurements, known differences, and recollection | [Browser comparison](dev/browser-comparison.md) |
| Standalone release timing and allocation measurements | [Performance harness](dev/performance-measurements.md) |
| Internal module boundaries and required regression checks | [Module reorganization](dev/module-reorganization.md) |

Snapshot and browser checks cover fixed cases; they do not certify general
CSS or WPT conformance.

## Records

Measurement and diagnostic records in `docs/records/`; they describe the
recorded machine, toolchain, and scope at the time, not a live guarantee.
The raw data that records cite under `docs/records/data/` and
`dev/raikiri/data/` has been removed from the tree; recover it from commit
`1b2e1b7` with `git restore --source=1b2e1b7 -- docs/records/data dev/raikiri/data`.
Both directories are ignored, so new raw data stays local. Inputs that the
raikiri examples read at build time live in `dev/raikiri/inputs/`.

| Topic | Record |
| --- | --- |
| Earlier shaping measurements and their scope | [Shaping measurement record](records/shaping-measurements.md) |
| `ch`/`ic` unit-resolution cost before and after PR #87 | [Font-unit cost record](records/ch-unit-cost.md) |
| Bounded `ch`/`ic` cache cost and exact-width validation | [Font-unit cache record](records/ch-unit-cache.md) |
| Build-stage slice initialization profile and before/after timing | [Slice initialization record](records/initialize-slices-build-profile.md) |
| SHODO-1 retained unit-spacing memory and before/after timing | [Spacing memory record](records/shodo-1-spacing-memory-2026-10-11.md) |
| SHODO-15 paragraph-end reshape width and regression checks | [Paragraph-end width record](records/shodo-15-paragraph-end-2026-10-12.md) |
| SHODO-2 descriptor presence allocations and fixed-font matching | [Descriptor presence record](records/shodo-2-descriptor-2026-10-12.md) |
| SHODO-3 accepted-line temporary shifts, allocations, peaks, and timing | [Block-shift materialization record](records/shodo-3-block-shifts-2026-10-12.md) |
| SHODO-4 auxiliary emphasis extents, numeric effects, and memory/CPU tradeoff | [Emphasis extents record](records/shodo-4-emphasis-extents-2026-10-12.md) |
| SHODO-5 match-cache eviction policies and rejected hit/retention tradeoff | [Match-cache evaluation](records/shodo-5-match-cache-2026-10-12.md) |
| SHODO-6 guarded Balance trial summaries, fallback coverage and stage tradeoffs | [Balance trial summary evaluation](records/shodo-6-balance-trial-summary-2026-10-12.md) |
| SHODO-13 Skrifa API compatibility, fixed snapshots and raikiri update order | [Skrifa upgrade record](records/shodo-13-skrifa-upgrade-2026-10-12.md) |
| SHODO-16 guarded first-line analysis/shaping reuse, exact limits and build costs | [First-line reuse evaluation](records/shodo-16-first-line-reuse-2026-10-12.md) |
| SHODO-17 first-line intrinsic single-pass calculation and fallback scope | [First-line intrinsic record](records/shodo-17-first-line-intrinsic-2026-10-12.md) |
| Frozen raikiri S4 residual fields, all109 document classification and caller gaps | [raikiri style diagnostics](records/raikiri-style-diagnostics.md) |
| Representative caller wiring of hanging-punctuation none/first | [raikiri hanging-punctuation](records/raikiri-hanging-punctuation.md) |
| Representative caller ownership split of flow/paint CSS | [raikiri style handoff](records/raikiri-style-handoff.md) |
| Reproduction and stage attribution of the saved S4 candidate increase | [raikiri jt1 regression](records/raikiri-jt1-regression.md) |
| An unsent proposal concerning upstream shaping status | [harfrust status proposal](records/harfrust-shaping-status-proposal.md) |

## Design history (`docs/superpowers/`)

The [foundation design](superpowers/specs/2026-09-26-shodo-foundation-design.md),
[design specifications](superpowers/specs/), and
[implementation plans](superpowers/plans/) preserve the project's design history,
mostly in Japanese. They can describe planned work, superseded choices, or APIs
that have since changed. Check current guides, source, and tests before treating
a design document as an implemented contract. This directory's name and layout
are fixed by the superpowers plugin's own conventions and are not reorganized
along with the rest of `docs/`.
