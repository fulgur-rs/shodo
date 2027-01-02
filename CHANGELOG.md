# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.0.71](https://github.com/fulgur-rs/shodo/compare/v0.0.70...v0.0.71) - 2027-01-02

### Other

- Merge pull request #553 from fulgur-rs/docs/max-content-inline-size
- clarify how max_content handles wrapping and forced breaks

## [0.0.70](https://github.com/fulgur-rs/shodo/compare/v0.0.69...v0.0.70) - 2027-01-01

### Fixed

- bound compact style cache memory and release raw input before shaping

## [0.0.69](https://github.com/fulgur-rs/shodo/compare/v0.0.68...v0.0.69) - 2026-12-30

### Fixed

- keep percent edge queries on compact paragraphs

### Other

- keep simple text alignment on compact paragraphs

## [0.0.68](https://github.com/fulgur-rs/shodo/compare/v0.0.67...v0.0.68) - 2026-12-29

### Added

- *(paragraph)* reuse admitted root styles across individual text nodes

### Fixed

- *(layout)* handle glyphless emphasis, shifted combinations and unmatched ruby cuts

### Other

- inline compact label storage and share resolved root metrics
- lay out compact paragraphs and expose glyph views directly
- build and measure short prepared paragraphs directly
- Share paragraph ownership and isolate glyph reads for accepted lines
- Merge pull request #543 from fulgur-rs/perf/lazy-hanging
- Merge pull request #542 from fulgur-rs/perf/line-buffer
- Defer hanging width tables until the first eligible unit
- Merge pull request #541 from fulgur-rs/perf/width-reuse
- Append fixed-width paragraph lines to reusable caller storage
- Reuse proven unbreakable advances for intrinsic and fitting line scans
- Merge pull request #537 from fulgur-rs/fix/layout-boundary-panics
- Merge pull request #540 from fulgur-rs/perf/line-extras
- *(output)* allocate optional line records only when needed
- *(line)* share tight edge windows with their cache snapshots
- *(limits)* track replay exclusions only during a capture
- *(paragraph)* share live single-style tables across paragraphs
- *(shape)* store glyph offsets together and omit trailing zero pairs

## [0.0.67](https://github.com/fulgur-rs/shodo/compare/v0.0.66...v0.0.67) - 2026-12-29

### Other

- *(line)* check the range cache root before nested datasets
- *(line)* keep the active spacing frame in the cursor
- *(line)* skip ancestor tables for flat inline boxes
- *(line)* store inline spacing tree properties together per node
- *(line)* inline punctuation boundary checks during spacing
- *(line)* skip source decoding for ordinary glyphs in punctuation geometry
- *(analysis)* prefilter bidi control scans in break projections
- *(analysis)* keep identity break projections inline
- *(font)* skip redundant remainder for full thread cache slots
- *(analysis)* avoid temporary allocations for common line break profiles
- *(paragraph)* avoid recloning the unchanged root style
- *(analysis)* resolve scripts during lookup and skip the settled suffix
- *(line)* skip the second punctuation lookup after ordinary characters
- *(line)* accumulate glyph origins without a prefix vector
- *(line)* walk overlay glyph owners without per-unit vectors
- *(line)* reuse selectable cluster slices for glyph positioning
- *(line)* avoid temporary ancestor vectors on continuation lines
- *(shape)* reserve exact glyph columns for complete windows
- *(paragraph)* reserve cluster indexes from slice counts
- *(line)* skip slice reconstruction for single-scalar clusters
- *(shape)* carry corrected cluster boundaries across glyph groups
- Merge pull request #510 from fulgur-rs/perf/tracking-conversion
- *(line)* reuse warning-free letter spacing conversions

## [0.0.66](https://github.com/fulgur-rs/shodo/compare/v0.0.65...v0.0.66) - 2026-12-29

### Other

- *(line)* reuse paragraph spacing summaries on unhyphenated lines
- Merge pull request #508 from fulgur-rs/perf/unit-capacity
- *(analysis)* size and emit text units by cluster
- Merge pull request #507 from fulgur-rs/test/deep-ruby-probe-budgets
- Merge pull request #506 from fulgur-rs/perf/spacing-order
- *(perf)* keep deep ruby probes within explicit work budgets
- *(line)* skip bidi reorder vectors for base-level spacing
- Merge pull request #505 from fulgur-rs/perf/compact-hanging-prefix
- Merge pull request #504 from fulgur-rs/perf/descending-glyph-order
- *(line)* store one hanging-space stop per boundary
- *(shape)* traverse descending glyph clusters in place
- Merge pull request #503 from fulgur-rs/perf/nested-text-windows
- Merge pull request #502 from fulgur-rs/perf/first-line-root
- *(limits)* bind nested text and run windows at base entry
- Merge pull request #501 from fulgur-rs/perf/metric-ancestors
- *(paragraph)* avoid cloning discarded first-line style fields
- Merge pull request #499 from fulgur-rs/perf/spacing-language
- *(line)* reuse enclosing box metrics across clipped ruby ranges
- Merge pull request #500 from fulgur-rs/perf/index-hyphen-ends
- *(line)* keep small spacing language tables on the stack
- *(line)* precompute discretionary hyphen cuts across closing controls
- Merge pull request #498 from fulgur-rs/perf/nested-scope-charges
- Merge pull request #497 from fulgur-rs/perf/autospace-properties
- Merge pull request #496 from fulgur-rs/perf/ruby-completed-subtrees
- Merge pull request #495 from fulgur-rs/perf/nested-ruby-cuts
- *(limits)* group the nested charge guard with the scan metrics
- *(limits)* batch nested ruby charges within shared headroom
- Merge pull request #494 from fulgur-rs/perf/shaper-cache-eviction
- *(line)* reuse Unicode categories and skip redundant ASCII spacing lookups
- Merge pull request #492 from fulgur-rs/perf/style-work-reuse
- Merge pull request #493 from fulgur-rs/perf/ruby-spacing-ranges
- *(ruby)* reuse completed subtree summaries on accepted lines
- Merge pull request #491 from fulgur-rs/perf/accesskit-ruby-bounds
- Merge pull request #490 from fulgur-rs/perf/preserved-space-boundaries
- *(ruby)* coordinate nested breaks from completed child cuts
- *(font)* share lazy LRU eviction and speed up shaper lookups
- *(line)* reuse spacing summaries through empty embedding edges
- *(builder)* reuse style work charges within one lookup
- *(accesskit)* measure nested ruby overflow once per annotation
- *(line)* share precomputed whitespace obstructions across layout
- *(builder)* construct the admitted root style directly
- *(analysis)* resolve bidi levels in the unit flags pass
- Merge pull request #487 from fulgur-rs/perf/cluster-index
- Merge pull request #486 from fulgur-rs/perf/nested-isolate-spacing
- *(paragraph)* reuse the selectable index for unsplit shaping clusters
- *(line)* cover repeated isolate nodes and spacing context changes
- *(font)* use rustc-hash for 64-bit match keys
- *(font)* store child maps only for branching fallback prefixes
- *(font)* avoid full LRU scans in large match caches
- *(font)* intern match queries by hash and track live shared slots
- *(font)* index fallback families by script and language subtags
- *(line)* reuse scanned spacing across transparent bidi markers
- *(bidi)* merge reissued isolates and cloned start edges in one pass
- *(unicode)* skip property lookups outside relevant ranges
- *(limits)* initialize paragraph frames once and reserve only needed slots
- Merge pull request #482 from fulgur-rs/perf/ledger-root-charge
- Merge pull request #481 from fulgur-rs/perf/ogham-bidi-walks
- *(limits)* apply simple root charges in one scope visit
- *(bidi)* compare open box indices when placing isolate initiators
- *(ruby)* merge trailing Ogham removals and index overlapping ranges
- *(analysis)* skip whitespace removal flags without segment breaks
- Merge pull request #479 from fulgur-rs/perf/unit-whitespace
- Merge pull request #478 from fulgur-rs/perf/bounded-layout-walks
- *(line)* classify hanging and transparent units once after slicing
- *(shape)* reuse the variation index to clamp design coordinates
- *(ruby)* read the outer base endpoints for ellipsis
- *(line)* reuse the common box path in both bidi passes
- Merge pull request #477 from fulgur-rs/perf/bracket-prefilter
- Merge pull request #476 from fulgur-rs/perf/generated-source-ranges
- *(analysis)* skip bracket pair scans for non-brackets
- *(accessibility)* bound generated source lookups to each line
- Merge pull request #475 from fulgur-rs/perf/line-gap-storage
- Merge pull request #474 from fulgur-rs/docs/rustdoc-usage
- *(spacing)* select internal autospace gaps once per line
- *(builder)* defer style indexing until a lookup needs it
- clarify paragraph measurement, text offsets and Cargo features
- Merge pull request #471 from fulgur-rs/perf/inline-label-itemization
- *(itemize)* reuse single-text paths inside inline boxes

## [0.0.65](https://github.com/fulgur-rs/shodo/compare/v0.0.64...v0.0.65) - 2026-12-28

### Fixed

- *(emphasis)* rest marks on the em edges the line reserves them past

## [0.0.64](https://github.com/fulgur-rs/shodo/compare/v0.0.63...v0.0.64) - 2026-12-27

### Added

- *(line)* trim the first and last lines with text-box-trim

### Fixed

- *(line)* keep the caller's leading out of reusable annotation space
- *(line)* drop trimmed leading from the reusable annotation space
- *(line)* count decorated empty inline boxes as line content
- *(line)* trim before the caller's leading and center upright em boxes

### Other

- *(line)* cover text-box-trim in line trials and after out-of-flow boxes

## [0.0.63](https://github.com/fulgur-rs/shodo/compare/v0.0.62...v0.0.63) - 2026-12-26

### Added

- *(output)* add Line::truncate_with_block_ellipsis for line-clamp

### Fixed

- *(output)* start the ellipsis text at a dropped tab
- *(output)* keep hanging spaces out of a block ellipsis position
- *(output)* keep a fitting tab that does not hang before a block ellipsis
- *(line)* keep quirk struts, bidi order, tracking and metrics in step with hanging separators
- *(line)* remove the glyph of a trailing collapsible ogham space mark
- *(line)* hang other space separators at the end of a line
- *(output)* skip out-of-flow anchors and keep end atoms when dropping hanging spaces
- *(output)* keep hanging punctuation and end-of-content atoms under a block ellipsis

### Other

- Merge pull request #462 from fulgur-rs/claude/block-ellipsis
- Merge pull request #464 from fulgur-rs/claude/other-space-hang

## [0.0.62](https://github.com/fulgur-rs/shodo/compare/v0.0.61...v0.0.62) - 2026-12-26

### Added

- *(first-line)* first-line inline edges and leading blocks with lines

### Other

- Merge pull request #460 from fulgur-rs/claude/first-line-edges-and-block-lines
- Cover first-line edge limit failures and drop an unreachable token check
- Carry first-line state through break plans and count first-line edges against limits

## [0.0.61](https://github.com/fulgur-rs/shodo/compare/v0.0.60...v0.0.61) - 2026-12-26

### Other

- Share simple paragraph layout across uniform node ID translations
- *(line)* index spacing across tracked text and transparent inline markers
- Skip disjoint subtrees and identity joins in spacing range queries
- *(build)* shape directly from analysis for immediate paragraph builds

## [0.0.60](https://github.com/fulgur-rs/shodo/compare/v0.0.59...v0.0.60) - 2026-12-25

### Other

- *(analysis)* reuse paragraph boundaries and streamline text itemization
- Merge pull request #453 from fulgur-rs/perf/raikiri-layout-reuse
- *(layout)* reuse font data across paragraphs and reduce per-paragraph allocations
- move layout and shaping unit tests into sibling modules

## [0.0.59](https://github.com/fulgur-rs/shodo/compare/v0.0.58...v0.0.59) - 2026-12-24

### Other

- Place ruby memo tests after the implementation for Clippy 1.101
- Avoid unnecessary closures flagged by Clippy 1.101
- Separate ellipsis output limits from GSUB expansion preflight

## [0.0.58](https://github.com/fulgur-rs/shodo/compare/v0.0.57...v0.0.58) - 2026-12-24

### Other

- *(itemize)* build runs directly for short ASCII labels

## [0.0.57](https://github.com/fulgur-rs/shodo/compare/v0.0.56...v0.0.57) - 2026-12-22

### Fixed

- *(paragraph)* charge block strut transitions to the analysis budget
- *(line)* exclude rebuilt fragment reservations from shaping replay
- *(shape)* distinguish terminal mappings and deletion-only lookups
- *(line)* avoid counting cloned continuations at unbreakable box markers
- *(shape)* preflight GSUB expansion windows and reject incomplete buffers
- *(ruby)* admit nested base work, merged cells and layout indexes
- *(line)* budget nested inline fragments and bidi edge placement
- bound font overrides, spare capacity and shared variation comparisons
- *(context)* release cached paragraph inputs on shrink
- *(ruby)* reserve mark height storage against analysis limits
- *(ruby)* index emphasis mark heights for clipped bases

### Other

- Merge pull request #440 from fulgur-rs/fix/inline-fragment-budgets
- Merge pull request #443 from fulgur-rs/fix/gsub-window
- Merge pull request #442 from fulgur-rs/fix/ruby-resource-accounting

## [0.0.56](https://github.com/fulgur-rs/shodo/compare/v0.0.55...v0.0.56) - 2026-12-21

### Fixed

- stack upright readings on the font-size-adjusted em box
- size upright vertical lines from the horizontal font height

## [0.0.55](https://github.com/fulgur-rs/shodo/compare/v0.0.54...v0.0.55) - 2026-12-21

### Other

- *(build)* skip unnecessary bidi lookups and retain colliding font matches

## [0.0.54](https://github.com/fulgur-rs/shodo/compare/v0.0.53...v0.0.54) - 2026-12-20

### Other

- Merge pull request #430 from fulgur-rs/docs/glyph-run-discoverability
- document glyph export for external renderers
- *(build)* cache line segmenters and skip hashing small query sets

## [0.0.53](https://github.com/fulgur-rs/shodo/compare/v0.0.52...v0.0.53) - 2026-12-19

### Other

- *(shape)* reserve glyph buffers and bound initial run capacity

## [0.0.52](https://github.com/fulgur-rs/shodo/compare/v0.0.51...v0.0.52) - 2026-12-18

### Other

- *(line)* reuse matching edge shapes at different paragraph offsets
- *(line)* use prefix sums for contextual gaps in source-order spacing ranges

## [0.0.51](https://github.com/fulgur-rs/shodo/compare/v0.0.50...v0.0.51) - 2026-12-17

### Fixed

- *(emphasis)* measure combined squares' annotations with the whole-pixel marks
- *(emphasis)* use the whole-pixel marks for atomics and combined squares
- *(emphasis)* reserve whole pixels for the marks

### Other

- *(shape)* append unpositioned single glyphs directly at the run pen
- *(analysis)* reuse the forward cursor for cluster boundary queries
- *(line)* advance typographic boundaries with the source
- *(line)* keep ordered single-byte clusters in place during slicing
- *(line)* read neutral spacing ranges directly from paragraph edges

## [0.0.50](https://github.com/fulgur-rs/shodo/compare/v0.0.49...v0.0.50) - 2026-12-17

### Added

- *(font)* register immutable shared files with independent admission checks

### Fixed

- *(font)* charge shared vector capacity against the layer budget
- *(ruby)* keep moved emphasis marks of nested readings in the stack
- *(ruby)* stack outer levels outside reading emphasis marks
- *(ruby)* rest outer levels on nested rubies' em stacks
- *(ruby)* stack annotations on em boxes like Blink

### Other

- Merge pull request #419 from fulgur-rs/feat/shared-font-resources
- *(ruby)* cover em measures of empty ranges

## [0.0.49](https://github.com/fulgur-rs/shodo/compare/v0.0.48...v0.0.49) - 2026-12-15

### Added

- break Japanese word-break: auto-phrase between phrases

### Fixed

- try auto-phrase hyphens only when no unhyphenated break fits
- let auto-phrase soft hyphens break only an overflowing line
- keep auto-phrase normal fallback ahead of overflow-wrap breaks

### Other

- cover a fallback break after an overflowing ideograph

## [0.0.48](https://github.com/fulgur-rs/shodo/compare/v0.0.47...v0.0.48) - 2026-12-15

### Added

- apply @font-face ascent, descent and line-gap overrides
- resolve nonlinear inline edges against the percentage basis
- follow the browser line-break table between ASCII characters
- accept a negative inline_start_offset

### Fixed

- center override metrics in upright text and document edge resolvers
- place a vertical inline box on its parent's dominant baseline

### Other

- Stream the ASCII break tailoring and drop unreachable override guards
- Place an inline box's content area on its own dominant baseline
- Merge branch 'main' into docs/readme-refresh
- point README installs at cargo add and list emphasis marks

## [0.0.47](https://github.com/fulgur-rs/shodo/compare/v0.0.46...v0.0.47) - 2026-12-11

### Other

- Merge pull request #408 from fulgur-rs/feat/simple-cell-glyphs
- Return the resolved font size with direct cell glyphs
- Expose typed cell glyphs and verify their advances against full layout
- Prototype direct ASCII cell glyphs and test width, variation and bidi boundaries

## [0.0.46](https://github.com/fulgur-rs/shodo/compare/v0.0.45...v0.0.46) - 2026-12-10

### Fixed

- measure a deferred hyphen cut before the box ends it pulls

### Other

- Keep a box end after a soft break on the line before in intrinsic sizes

## [0.0.45](https://github.com/fulgur-rs/shodo/compare/v0.0.44...v0.0.45) - 2026-12-07

### Added

- let a block in inline content set the strut of the lines after it
- tell out-of-flow boxes from atomic inlines in line-break overrides

### Fixed

- keep equally ranked faces when the primary face excludes U+0020
- skip faces whose unicode-range excludes U+0020 for the primary font
- size text with a fixed line-height from the primary font

### Other

- Merge pull request #406 from fulgur-rs/claude/project-thread-02q6py-1754
- cover generic families for the primary font
- normalize the primary font query once
- cover upright fallback runs with a fixed line-height

## [0.0.44](https://github.com/fulgur-rs/shodo/compare/v0.0.43...v0.0.44) - 2026-11-15

### Other

- share the style and limits of paragraphs built with one context

## [0.0.43](https://github.com/fulgur-rs/shodo/compare/v0.0.42...v0.0.43) - 2026-11-14

### Fixed

- *(bidi)* place inline box edges on the sides of the box's own direction

### Other

- Iterate the selection oracle's lines without indexing
- trim only the vectors that are cheap to move
- Iterate the selection lines and break profiles without indexing
- release the spare room of a built paragraph's vectors

## [0.0.42](https://github.com/fulgur-rs/shodo/compare/v0.0.41...v0.0.42) - 2026-11-08

### Fixed

- *(bidi)* move line-end isolate controls past every closing edge
- *(bidi)* keep reissued isolate controls outside cloned box edges
- *(bidi)* keep isolate controls as separators when reordering a line

### Other

- Merge pull request #395 from fulgur-rs/claude/project-thread-sdrw91

## [0.0.41](https://github.com/fulgur-rs/shodo/compare/v0.0.40...v0.0.41) - 2026-11-08

### Fixed

- shape probes ahead only when the loop could shape them itself

### Other

- keep only the instance inputs in window instance entries
- take a window's shape from its safe right-hand probe
- share edge-window font instances across paragraphs

## [0.0.40](https://github.com/fulgur-rs/shodo/compare/v0.0.39...v0.0.40) - 2026-11-03

### Added

- support caller-managed block-start line leading

### Other

- cover cached and empty-line leading contracts

## [0.0.39](https://github.com/fulgur-rs/shodo/compare/v0.0.38...v0.0.39) - 2026-11-03

### Added

- accept external line metrics (SHODO-71)

### Fixed

- keep allocation oracles aligned with decoration budget
- bound cloned decoration width preparation
- bound font validation across TTC faces
- enforce glyph budgets during combined-width trials (SHODO-67)
- admit shared ruby input before payload work (SHODO-65)
- bound cumulative style interning work (SHODO-64)

### Other

- Merge pull request #390 from fulgur-rs/feat/shodo-71-external-line-metrics
- reuse shared ruby style preparation and skip redundant comparisons
- *(deps)* bump HarfRust to 0.15

## [0.0.38](https://github.com/fulgur-rs/shodo/compare/v0.0.37...v0.0.38) - 2026-10-24

### Added

- *(font)* add FontOptions::whole_pixel_metrics

### Fixed

- *(line)* measure a vertical atomic's baseline from the line-over edge

### Other

- Merge pull request #378 from fulgur-rs/whole-pixel-font-metrics

## [0.0.37](https://github.com/fulgur-rs/shodo/compare/v0.0.36...v0.0.37) - 2026-10-19

### Fixed

- *(analysis)* center a combined square in layout units like a line
- *(ruby)* never hide an annotation that holds an atomic inline for matching its base

### Other

- Merge pull request #373 from fulgur-rs/perf/shodo-62-63
- Count area union tree queries
- Fix performance branch lint errors
- Index generated accessibility source lookups

## [0.0.36](https://github.com/fulgur-rs/shodo/compare/v0.0.35...v0.0.36) - 2026-10-17

### Added

- *(output)* expose per-character emphasis slots for shared clusters

### Other

- Merge pull request #366 from fulgur-rs/docs/public-rustdoc-review
- clarify shodo rustdoc and remove internal references

## [0.0.35](https://github.com/fulgur-rs/shodo/compare/v0.0.34...v0.0.35) - 2026-10-17

### Fixed

- *(ruby)* cap fallback em edges at the primary font like Blink
- *(ruby)* place annotations from the base style's primary-font edges

## [0.0.34](https://github.com/fulgur-rs/shodo/compare/v0.0.33...v0.0.34) - 2026-10-17

### Fixed

- *(breaks)* treat a full-width space after a soft hyphen the same way
- *(breaks)* take no hyphenated break at a soft hyphen before white space

## [0.0.33](https://github.com/fulgur-rs/shodo/compare/v0.0.32...v0.0.33) - 2026-10-17

### Added

- *(line)* add text-group-align padding to line alignment

### Fixed

- *(line)* normalize group padding with the other line lengths
- satisfy workspace clippy in allocation probe

### Other

- address SHODO-56 review findings
- remove provisional split-cluster arcs
- keep clipped context fixture within inline cap
- lazily construct punctuation glyph metrics
- inline shape item contexts
- borrow glyph starts without continuations
- skip uniform bidi opportunity reordering
- *(accessibility)* reduce output build scans
- share range intersections and test counter hooks
- share vertical metric and baseline helpers (SHODO-54)
- share memoized measurement protocol (SHODO-53)
- *(line)* share spaced edge replacement costs (SHODO-51)
- centralize warning checkpoints and rollback (SHODO-52)

## [0.0.32](https://github.com/fulgur-rs/shodo/compare/v0.0.31...v0.0.32) - 2026-10-15

### Fixed

- carry percentage edge metadata onto first-line annotation paragraphs
- keep percentage edge metadata on ruby annotation paragraphs
- resolve percentage inline edges inside ruby annotations

### Other

- reduce redundant work on first paragraph build
- reduce paragraph allocations and metrics retention

## [0.0.31](https://github.com/fulgur-rs/shodo/compare/v0.0.30...v0.0.31) - 2026-10-15

### Added

- resolve percentage inline-box margins and padding against a basis

### Fixed

- keep a negative px part of percentage padding until the sum is resolved
- keep randomized hashing for caller-chosen font query keys

### Other

- linearize bidi scope restarts and ruby hit paths
- reuse shared helpers and drop duplicated bookkeeping
- Merge pull request #348 from fulgur-rs/refactor/shodo-42-ledger
- *(shodo)* account paragraph and ruby limits in one ledger

## [0.0.30](https://github.com/fulgur-rs/shodo/compare/v0.0.29...v0.0.30) - 2026-10-14

### Added

- measure line-height: normal with the line builder's font metrics

### Fixed

- sanitize the style before measuring line-height: normal
- preserve bounded scan work with paragraph-owned width indexes
- *(line)* preserve scalar clipped-range warning order
- bound local-name verification decoding like the name index
- keep the test allocator balance signed
- charge Limits with a target-independent byte model (SHODO-39)
- keep the post-allocation measurement capacity check

### Other

- Merge pull request #346 from fulgur-rs/refactor/shodo-41-42
- *(line)* share indexed width geometry for SHODO-41
- Merge pull request #343 from fulgur-rs/refactor/shodo-50-minor-followups
- Merge pull request #342 from fulgur-rs/refactor/shodo-43-replay-memo
- Merge pull request #341 from fulgur-rs/refactor/shodo-47-style-admission
- Merge pull request #340 from fulgur-rs/refactor/shodo-46-shaping-env
- simplify internal layout bookkeeping (SHODO-50)
- unify style identities and font admission (SHODO-47)
- keep injected root metric outliers effective
- centralize vertical line-over geometry and root extents
- share shaping inputs and instance preparation (SHODO-46)
- share measurement memo replay policies (SHODO-43)
- share fixture font collection, SFNT reader and fvar builder
- Merge pull request #336 from fulgur-rs/fix/shodo-49-local-name-bound
- route pulled-closer cuts through pulls_after_break
- reuse the measured tracking in the cache index
- share candidate-width measurement between scan and cache
- use ? for the last fallback arm in take_fallback
- walk break analysis lookups with monotonic cursors
- take the ruby neighbour index once per D3 pass
- map itemize clusters with a byte cursor and resolve scripts from scalars
- use FastMap for index-keyed itemize and CFF origin maps
- share the completed-descendant walk in ruby measure
- share ruby prepare prologue and epilogue
- extract line helpers and drop unread trial and float-count fields
- dedupe line scan fallbacks, sanitize helpers and lazy warnings
- use FastMap and skip repeated parent inserts in ruby Frame
- share the primary-font ascent/descent selection in StyleMetrics
- name the typographic vertical and upright writing-mode predicates
- allocation oracles for the analysis byte model and edge cache (SHODO-38)
- centralize glyph and run-instance retained-byte accounting (SHODO-37)
- Merge remote-tracking branch 'origin/main' into perf/selected-edge-retention
- Merge pull request #327 from fulgur-rs/perf/neutral-spacing-summary
- Merge pull request #326 from fulgur-rs/perf/paint-geometry-reuse
- keep supplemental snapshots separate from ordinary glyph accounting
- Merge remote-tracking branch 'origin/main' into perf/lazy-hit-index
- Merge remote-tracking branch 'origin/main' into perf/neutral-spacing-summary
- Merge remote-tracking branch 'origin/main' into perf/paint-geometry-reuse
- Merge pull request #324 from fulgur-rs/refactor/shodo-ey4-candidate-measurement-cleanup
- clarify numeric equivalence of lazy hit bounds
- build coordinate hit trees on first query
- report coverage to Codecov
- simplify compact candidate measurement retention
- reuse finalized line geometry for paint spans
- append neutral compact spacing leaves directly
- *(line)* retain selected edges within unused measurement reserve
- Merge remote-tracking branch 'origin/main' into perf/shodo-35-edge-retention
- Merge pull request #322 from fulgur-rs/perf/shodo-34-outline-bounds
- preserve zero delta edge measurements and record retention checks
- *(output)* share bounded glyph outline bounds (SHODO-34)
- retain compact width results and build overlays directly
- retain compact width results and build overlays directly
- intern edge replay effects and compact measurement keys
- retain bounded edge candidate measurements separately from glyphs
- borrow shaped edge windows during candidate evaluation
- borrow shaped edge windows during candidate evaluation

## [0.0.29](https://github.com/fulgur-rs/shodo/compare/v0.0.28...v0.0.29) - 2026-10-13

### Fixed

- *(ruby)* avoid cloning suppressed snapshot warnings (SHODO-29)
- *(ruby)* bound structural validation before allocation (SHODO-28)

### Other

- Merge pull request #314 from fulgur-rs/fix/shodo-28-ruby-validation-budget

## [0.0.28](https://github.com/fulgur-rs/shodo/compare/v0.0.27...v0.0.28) - 2026-10-13

### Fixed

- *(font)* admit and share CSS descriptor metadata
- *(analysis)* bound transform and offset mapping metadata
- *(font)* bound shared CSS local name resolution

### Other

- Bound paragraph analysis payload and scratch admission
- *(deps)* upgrade harfrust to 0.14

## [0.0.27](https://github.com/fulgur-rs/shodo/compare/v0.0.26...v0.0.27) - 2026-10-12

### Fixed

- bound shaping item allocations
- wrap break-spaces after Unicode space separators
- preserve combined-width trial glyph limits
- retain visible punctuation boundaries across hanging tails
- align cached retries and hyphen widths with materialization
- *(spacing)* keep boundary terms for paragraphs with a first line
- retain closing-edge barriers before trailing whitespace
- account for hanging whitespace and pulled closing edges
- check reshaped width at paragraph end (SHODO-15)

### Other

- Avoid revalidating aliased TTC face offsets
- Fix cumulative native font retention budgets
- upgrade skrifa to 0.48 (SHODO-13)
- upgrade skrifa to 0.48 with compatible font metrics
- reduce spacing bookkeeping overhead
- fuse first-line intrinsic scans
- reject mismatched first-line floats before cloning
- reuse paint-only first-line shaping
- reuse paint-only first-line analysis
- record Balance summary coverage and stage tradeoffs (SHODO-6)
- summarize guarded Balance trial lines (SHODO-6)
- add typed Balance trial formatting driver (SHODO-6)
- evaluate match-cache eviction policies (SHODO-5)
- avoid discarded emphasis metric storage (SHODO-4)
- *(line)* defer block shifts until final metrics (SHODO-3)
- *(font)* borrow descriptor presence for selected matches
- Merge branch 'main' into claude/perf-plane-issues-yl441p
- *(spacing)* skip boundary spacing terms when a paragraph needs none
- Merge remote-tracking branch 'origin/main' into perf/shodo-1-spacing
- *(spacing)* compact retained unit summaries for SHODO-1

## [0.0.26](https://github.com/fulgur-rs/shodo/compare/v0.0.25...v0.0.26) - 2026-10-11

### Fixed

- *(line)* validate a deferred break before pulled closing units
- *(line)* check the plain edge of a deferred hyphen at the line end
- *(font)* bound a collection's per-thread entries by its match cache size
- *(line)* retain struts for hidden soft-hyphen lines
- *(punctuation)* trim upright vertical RTL brackets

### Other

- Merge remote-tracking branch 'origin/main' into claude/project-thread-6h8vda
- Merge origin/main into claude/project-thread-6h8vda
- Merge pull request #283 from fulgur-rs/claude/project-thread-ktevgw
- Merge pull request #284 from fulgur-rs/claude/project-thread-67iimx
- *(line)* bound pending soft hyphen candidates per scan
- Merge remote-tracking branch 'origin/main' into claude/project-thread-ktevgw
- *(line)* measure soft hyphen breaks only when the line overflows
- *(font)* add a per-thread front for the cluster match cache
- *(line)* slice normal ligatures only where a first line can end
- *(line)* defer edge reshapes of fitting break candidates
- *(shape)* avoid replaying explicit font variations
- *(quirks)* bound trailing-run and Close-chain queries

## [0.0.25](https://github.com/fulgur-rs/shodo/compare/v0.0.24...v0.0.25) - 2026-10-10

### Other

- Merge pull request #274 from fulgur-rs/claude/project-thread-tdggln
- *(line)* reuse style metrics across paragraphs of one layout context
- *(ruby)* protect intrinsic row accumulator from word eviction
- *(shaping)* reuse bounded font preparations within one call
- *(font)* share bounded registered candidate preparation
- *(line)* move intermediate fixed-width scans without cloning
- *(shape)* skip index allocation for ordered glyphs
- *(line)* split alignment and justification phases
- share bidi replacement and warning suppression

## [0.0.24](https://github.com/fulgur-rs/shodo/compare/v0.0.23...v0.0.24) - 2026-10-07

### Other

- *(font)* borrow canonical font query payloads

## [0.0.23](https://github.com/fulgur-rs/shodo/compare/v0.0.22...v0.0.23) - 2026-10-07

### Other

- *(builder)* hash structural style keys
- reuse punctuation geometry across shaped runs
- *(ruby)* retain intrinsic word and segment walks

## [0.0.22](https://github.com/fulgur-rs/shodo/compare/v0.0.21...v0.0.22) - 2026-10-07

### Other

- reuse styled-break eligibility across growing ranges

## [0.0.21](https://github.com/fulgur-rs/shodo/compare/v0.0.20...v0.0.21) - 2026-10-07

### Fixed

- evaluate each styled break independently in count mode
- keep styled break group geometry consistent with metrics
- gate styled break struts on quirks parent metrics

## [0.0.20](https://github.com/fulgur-rs/shodo/compare/v0.0.19...v0.0.20) - 2026-10-07

### Other

- retain edge windows within an accounted storage budget
- skip repeated line-profile parent registrations
- reduce source geometry and selection allocations

## [0.0.19](https://github.com/fulgur-rs/shodo/compare/v0.0.18...v0.0.19) - 2026-10-06

### Added

- expose local annotation overflow and reusable leading

### Fixed

- preserve accepted annotation geometry at composition boundaries

### Other

- Merge remote-tracking branch 'origin/main' into feat/shodo-q57-annotation-space
- verify annotation space across retained and aligned content
- Merge remote-tracking branch 'origin/main' into feat/shodo-q57-annotation-space
- Fix emphasis clearance outside same-side ruby annotations

### Added

- Expose `Line::annotation_metrics` with per-side annotation overflow and unused
  leading for caller-owned spacing between lines and blocks.
- Add `ParagraphBuilder::push_forced_break_with_style` for an independent
  break strut, and `Line::forced_break` to read its node and effective style.

## [0.0.18](https://github.com/fulgur-rs/shodo/compare/v0.0.17...v0.0.18) - 2026-10-06

### Added

- add Line::truncate_with_ellipsis for text-overflow: ellipsis
- reserve line-box extent for emphasis marks
- add first_letter_range for ::first-letter text
- report the color glyph formats a face carries

### Fixed

- harden ellipsis truncation for spacing, boxes and long lines
- mark emphasized atomics and trim fallback runs to their em box
- lay out emphasis marks as annotation overflow like Chromium 152
- match Chromium for punctuation-only text and raw input
- read color record arrays and document what the formats skip

## [0.0.17](https://github.com/fulgur-rs/shodo/compare/v0.0.16...v0.0.17) - 2026-10-06

### Fixed

- match Blink pending vertical-align credit for br struts

### Other

- Merge pull request #236 from fulgur-rs/fix/shodo-9kt-pending-vertical-align

## [0.0.16](https://github.com/fulgur-rs/shodo/compare/v0.0.15...v0.0.16) - 2026-10-06

### Added

- add the quirks-mode line strut predicate
- add ParagraphStyle::line_height_quirk
- bound ruby line measurement work per layout call

### Fixed

- apply the quirks-mode strut rule to ruby metric probes
- suppress quirks-mode struts per line in retained metrics
- charge restarted ruby walks and exempt the float placement probe
- keep ruby range caches for both intrinsic atomic revisions
- cap the ruby block size caches
- charge ruby range cache hits like cold measurements

### Other

- pin DI as a known vertical-align difference
- move ruby quirk parity tests into their own module
- pin remaining quirks matrix cases and the ruby root strut
- narrow quirk helpers and assert the trailing group bound
- compute vertical-align group deltas once
- pin shifts of suppressed and ghost vertical-align groups
- rewrap the max_ruby_line_work field docs
- stash range caches only once atomic revisions alternate
- Merge pull request #232 from fulgur-rs/fix/shodo-tj5-cache-free-charges
- pin refused block replays against a cache-free context

## [0.0.15](https://github.com/fulgur-rs/shodo/compare/v0.0.14...v0.0.15) - 2026-10-05

### Added

- apply hanging-punctuation per inline box

### Fixed

- keep ruby annotation lanes free of per-run hanging
- keep ruby measurement free of per-run hanging
- keep run-byte splits before authored bidi controls
- flag grapheme starts after transparent gaps

### Other

- cover per-run allow_end and root and first-line hanging
- document hanging-punctuation flags
- pin the bidi control flag after projected content
- cover a mixed tab prefix and make the golden update fail loudly
- run the alternating tab starts check under tab-driven invalidation
- pin linear ruby measurement and exact replay with preserved tabs
- move the range cache generation only on tab steps with saturation
- record tab range widths and saturation before shodo-b7d

## [0.0.14](https://github.com/fulgur-rs/shodo/compare/v0.0.13...v0.0.14) - 2026-10-05

### Fixed

- classify dot and colon punctuation from the shaped glyph
- measure upright vertical punctuation blanks along the y axis
- bound nested ruby accumulator slots and pin reverse composition
- keep the incremental ruby walk fail-closed on cut placement

### Other

- drop a redundant accumulator reset and test-only replay gate
- report sibling ruby operation counts for the shodo-2j6 record
- cover sibling ruby accumulator paths against the reference
- answer clipped ruby ancestors' descendant reads from the accumulator tree
- re-measure ruby containers only for profile and edge window changes
- re-measure only ruby containers next to newly selected units
- measure ruby candidates through the container accumulator
- add the ruby container accumulator and its segment tree
- detach shared ruby profile effects and note container dependencies
- measure ruby containers one at a time behind a descendants view
- add effect sequencing, repetition and frame-targeted replay
- split the ruby range cache generation into fills and epoch
- Merge pull request #223 from fulgur-rs/fix/shodo-d77-deep-ruby-break
- document the ruby memo bounds, mid-operation reset and nested wall-clock cause
- assert distinct memo keys for intrinsic atomics
- bound the ruby through memo to look-ahead probes and release its capacity
- add shodo-d77 ruby depth probe
- sharpen ruby memo reach assertions
- resume the ruby look-ahead walk for growing probe ends (shodo-d77)
- memoize ruby candidate cores per operation by look-ahead endpoint (shodo-d77)
- share one selected ruby line profile per candidate with exact replay (shodo-d77)
- keep ruby metric and neighbor indexes in value slots (shodo-d77)
- cover float, forced-break and clear points in ruby memo harness
- add reference path and D^2 guards for ruby candidates (shodo-d77)

## [0.0.13](https://github.com/fulgur-rs/shodo/compare/v0.0.12...v0.0.13) - 2026-10-05

### Fixed

- guard proportional quote cluster classification
- classify proportional closing quotes for pairing

## [0.0.12](https://github.com/fulgur-rs/shodo/compare/v0.0.11...v0.0.12) - 2026-10-04

### Added

- space UTR #59 conditional punctuation for Chinese autospace (shodo-bor)

### Fixed

- prevent text-autospace across U+200B (shodo-6vb)
- remove needless borrows in TCY probe fixtures

### Other

- Merge pull request #219 from fulgur-rs/feat/shodo-9ye-word-spacing-percent
- Merge pull request #218 from fulgur-rs/perf/shodo-t3t-tcy-probe-reuse
- record empty combine span scan measurements
- push missing-font notdef glyphs without temporary runs
- pin CFF origin cache to one shaping input
- prepare shaping face state once per input
- keep shaping window contexts inline
- measure ruby content restoration scans
- measure TCY width probes under ruby scopes
- Optimize ruby alignment group and gap storage
- share first-line whitespace flags
- lazily format suppressed warning messages
- reuse StyleMetrics probe instances
- skip Ruby base ancestor Vec scans
- Merge remote-tracking branch 'origin/main' into docs/rustdoc-guides
- Merge pull request #205 from fulgur-rs/docs/rustdoc-lines
- Merge pull request #204 from fulgur-rs/docs/rustdoc-builders
- explain paragraph builder input contracts
- borrow Ruby base caret stop ranges
- avoid ruby hit paths in regular hit testing

## [0.0.11](https://github.com/fulgur-rs/shodo/compare/v0.0.10...v0.0.11) - 2026-10-03

### Other

- avoid bidi text copy without line separator
- reuse combined width trial shapes
- reduce style metrics cache miss cost
- reuse metrics across paint-only styles
- share identical paragraph font metrics
- streamline paint geometry cluster scans ([#190](https://github.com/fulgur-rs/shodo/pull/190))
- cover empty combined geometry fallback
- streamline paint geometry cluster scans
- adapt ruby index split axis
- index ruby hit bounds
- Index font matching candidates
- use cursors for grapheme itemization

## [0.0.10](https://github.com/fulgur-rs/shodo/compare/v0.0.9...v0.0.10) - 2026-10-02

### Fixed

- keep default-ignorable characters invisible
- budget ruby cut search before traversing candidates
- resolve accessible glyph owners with a monotone cursor
- index variation settings without quadratic scans
- share shaping features across paragraph and line edges
- charge GDEF mark sets to cumulative work budget

### Fixed

- Keep default-ignorable characters invisible through font fallback and shaping, while preserving their logical text, source clusters, and discretionary hyphens.

## [0.0.9](https://github.com/fulgur-rs/shodo/compare/v0.0.8...v0.0.9) - 2026-10-02

### Other

- Merge remote-tracking branch 'origin/main' into perf/t6q-6-decoration-ancestors
- Merge pull request #175 from fulgur-rs/perf/t6q-9-cluster-ends
- Merge pull request #174 from fulgur-rs/perf/t6q-4-paint-geometry
- Merge remote-tracking branch 'origin/main' into perf/t6q-4-paint-geometry
- *(paint)* build shared geometry without navigation indexes
- Merge pull request #169 from fulgur-rs/perf/t6q-1-ruby-hit
- Merge remote-tracking branch 'origin/main' into perf/t6q-1-ruby-hit
- avoid repeated nested ruby hit searches

## [0.0.8](https://github.com/fulgur-rs/shodo/compare/v0.0.7...v0.0.8) - 2026-10-02

### Added

- *(font)* expose family name for FontId (shodo-9se)
- support word-space-transform in inline styles
- expose inline box baseline

### Fixed

- *(font)* ignore empty preferred family names
- preserve paragraph advance contract for hanging punctuation
- include leading hanging punctuation in inline size
- preserve word-space transforms in text combine

### Other

- Preserve warning order after context-free analysis
- Analyze first-line data before shaping
- Split paragraph analysis from shaping
- clarify object replacement text contracts
- satisfy clippy in word-space-transform cases
- Test slice offsets with RTL inline boxes
- Expose slice coordinates for inline box fragments
- Merge pull request #155 from fulgur-rs/feat/20v-inline-box-baseline

## [0.0.7](https://github.com/fulgur-rs/shodo/compare/v0.0.6...v0.0.7) - 2026-10-01

### Added

- *(style)* add word-break break-word
- *(output)* expose inline box start edge direction
- add paragraph width measurement methods
- *(font)* expose shared and document generations for reuse
- expose glyph sources and line DOM owners
- *(output)* expose physical glyph outline origins
- *(line)* construct constraints from physical insets
- *(line)* expose complete trailing whitespace advance
- *(font)* expose bundled-only discovery policy

### Fixed

- *(line)* apply each-line indent after block-in-inline
- *(line)* justify Unicode word separators consistently
- *(line)* keep disabled justification at line start
- retain MSRV-compatible atomic update on Rust 1.99
- *(output)* trim collapsible spaces from inline box widths
- *(text)* complete Unicode full-width mappings
- *(font)* keep native discovery outside registration budgets
- *(font)* stabilize native fallback across lazy materialization

### Other

- allow concurrent font cache hits

### Fixed

- Honor `text-indent: each-line` after block-in-inline boundaries in line
  layout, intrinsic sizing and Pretty wrap planning.

- Include NBSP and other Unicode word separators in word justification so
  preserved space runs align like their nonbreaking-space equivalents.

- Keep `text-justify: none` at line start when alignment requests justification,
  including `text-align-last: justify`, while retaining explicit end/center alignment.

- Allow concurrent font-cache hits across shared collection clones, retaining
  bounded LRU caches without waiting for font catalog access.

- Exclude collapsible line-end spaces from inline background and border widths;
  keep preserved hanging spaces inside their boxes, including after bidi resets.

- Complete `text-transform: full-width` Unicode mappings for halfwidth Hangul,
  currency symbols, white parentheses, arrows and shapes.

- Exempt lazily materialized platform faces from per-layer registration budgets,
  while preserving individual font validation and explicit CSS source limits.

- Keep font fallback independent of lazy platform-face materialization order;
  platform faces no longer enter the explicitly registered last-resort list,
  and equal-ranked native sources retain their catalog identity ordering.

### Added

- `FontCollection::generations()` exposes shared/document counters for reuse
  keys, including shared generic and fallback configuration changes.

- `GlyphRunView::source()` reports caller text origins and `Line::owners()`
  lists DOM source ranges without scanning fragments separately for each node.

- `GlyphRunView::physical_origin()` returns container-relative outline positions
  with line offsets, RTL shaping advances and vertical writing modes resolved.

- `LineConstraint::from_physical_insets()` converts physical float insets
  into the available inline size and logical start offset in all writing modes.

- `Line::trailing_whitespace()` exposes trailing space and tab advances,
  including both retained and hanging whitespace; clarify `hang_end()` docs.

- `FontCollection::is_bundled_only()` exposes the system-font discovery policy,
  including the shared-root policy inherited by document layers.

## [0.0.6](https://github.com/fulgur-rs/shodo/compare/v0.0.5...v0.0.6) - 2026-10-01

### Fixed

- invalidate completed trials before intervening context work
- *(ruby)* check aggregate text budget before normalization
- *(font)* reject malformed variation axis ranges

### Other

- Merge pull request #134 from fulgur-rs/perf/c91-5-balance-summary
- stream Balance endpoints and publish aggregate results
- Merge pull request #132 from fulgur-rs/perf/c91-4-height-retry
- bound retry ownership and exclude warned ruby owners
- reuse bounded completed lines on clean height retries
- Merge pull request #130 from fulgur-rs/perf/c91-3-borrow-edge-input
- Merge pull request #128 from fulgur-rs/fix/font-axis-validation
- Merge pull request #125 from fulgur-rs/perf/c91-1-line-clone
- initialize bounded warnings in iterator controls
- compare internal line ownership across fixed font drivers
- avoid unused previous Line clones in break_all

### Fixed

- Bound owned style data and interning keys before cloning, including first-line
  and ruby inputs, with `Limits::max_style_bytes` (64 MiB by default).

## [0.0.5](https://github.com/fulgur-rs/shodo/compare/v0.0.4...v0.0.5) - 2026-10-01

### Fixed

- *(perf)* bound dense ruby cursor table metadata
- reset intrinsic edge reshape budget per call (shodo-sbp.1)

### Other

- search recent shaping data from the MRU end
- search recent shape plans from the MRU end
- construct preliminary font coordinates only for size adjust
- *(font)* reuse acquired face for run metrics
- *(shape)* construct final run features once
- *(font)* share cached matches for internal shaping
- *(selection)* bypass interval traversal for covered ranges
- *(selection)* prune candidates with a source interval index
- *(ruby)* share cursor rows and retain sparse lane changes
- borrow finalized caret cuts during line index construction
- borrow shaping window scalars and original metadata
- compact ruby candidate column measurement arrays
- restrict ruby candidate annotation lane visits
- *(line)* avoid ancestor vectors in decoration widths
- *(itemize)* finalize following context once per run

### Fixed

- Reset the edge reshape budget for each intrinsic size measurement so reusing a layout context preserves min/max-content widths.

## [0.0.4](https://github.com/fulgur-rs/shodo/compare/v0.0.3...v0.0.4) - 2026-09-30

### Added

- match Parley character-count line breaks
- add processed grapheme limit to line layout
- support CSS word-break manual

### Fixed

- pass first-line cursor map through deep shrink retry
- resolve CSS ch and ic through shaping advance
- *(font)* align ch advance with shaped glyph rounding

### Other

- Merge remote-tracking branch 'origin/main' into feat/aqy-character-limit
- Rescan deeply narrower plain lines before building wide indexes
- Avoid duplicate TCY rejection warnings with first-line styles
- Warn when text-combine-upright: all candidates are rejected across a box boundary
- Exclude upright vertical letters and digits from autospace
- Cache resolved ch and ic units per font layer
- Resolve manual SA text as AL for line breaking
- Merge pull request #87 from fulgur-rs/fix/afq-ch-advance

## [0.0.3](https://github.com/fulgur-rs/shodo/compare/v0.0.2...v0.0.3) - 2026-09-29

### Other

- *(metric_index)* split scalar and content queries
- Merge pull request #83 from fulgur-rs/refactor/c6r56-window-tests
- *(windows)* extract edge-window regression tests
- Merge pull request #81 from fulgur-rs/refactor/c6r53-paragraph-build
- Merge pull request #80 from fulgur-rs/perf/xy2-build-profile
- *(output)* separate line and glyph operations
- *(shape)* extract regression tests
- Merge pull request #76 from fulgur-rs/refactor/c6r54-font-matching-tests
- *(font)* extract matching and retention tests

## [0.0.2](https://github.com/fulgur-rs/shodo/compare/v0.0.1...v0.0.2) - 2026-09-29

### Other

- *(line)* defer edge adjustment to break candidates and walk selectable clusters once
- consolidate Python tools under tools/, reorganize docs/
- split dev/fixtures into fixtures/harness/raikiri crates
- move shodo to crates/shodo, make the root a virtual workspace

## [0.0.1](https://github.com/fulgur-rs/shodo/compare/v0.0.0...v0.0.1) - 2026-09-28

### Added

- *(examples)* render retained ruby annotations
- *(ruby)* expose annotation source and hit relationships
- *(ruby)* align and position ruby with safe overhang
- *(ruby)* lay out coordinated annotation fragments
- *(ruby)* shape annotation lanes and coordinate safe cuts
- *(ruby)* retain paired source-preserving input
- *(examples)* render accepted color emoji bitmaps
- *(fixtures)* add pinned real emoji fonts and opt-in loading
- add optional AccessKit layout adapter
- expose retained accessibility text and positions
- demonstrate retained text colors and solid decorations
- expose source decoration spans in final layout
- retain source paint styles through glyph output
- render and verify vertical layouts
- compose text-combine-upright runs
- preprocess TCY text and select applicable width glyphs
- establish TCY paint geometry and internal carets
- complete vertical shaping and baseline contracts
- shape vertical glyphs with font metrics and transforms
- classify vertical grapheme orientation
- preserve Japanese punctuation boundaries during justification
- integrate punctuation trimming and hanging into line layout
- enforce CSS Japanese line-break strictness
- render fixed real-glyph snapshot cases
- add fixed standalone performance workloads
- add public API glyph and atomic PNG example
- accept resolved first-line styles per inline
- add visual selection and caret navigation
- expose caret geometry and coordinate hit testing
- add bidi-aware inter-script text autospace
- apply consistent character and word spacing to line layout
- resolve horizontal line boxes from actual font metrics
- preserve first-line analysis and shaping resource contracts
- retain first-line text sets and exact continuation cursors
- consume CSS breaks and reshape bounded line edges
- measure and validate bounded line shaping windows
- select intra-cluster breaks and own discretionary glyph sources
- retain shaping instances and complete OpenType style support
- shape matched fonts and retain bounded shaping context
- analyze graphemes and CSS line break opportunities
- apply locale-sensitive text transforms with mappings
- process IFC segment breaks and bidi boundaries
- validate font cache work and decode bounded web font streams
- expose real font metrics units and shared shaper data
- resolve local font faces and ordered CSS sources
- match CSS font ranges and locale-aware cluster fallbacks
- register selected CSS font faces transactionally
- complete bounded line edge reshaping
- plan balanced and pretty line breaks
- measure atomic and float intrinsic widths
- add paragraph line iteration helpers
- support incremental float line layout
- align and justify line fragments
- enforce line block size constraints
- measure inline and atomic line boxes

### Fixed

- *(ruby)* preserve source scopes and bound sequential layout work
- fix accessibility source anchors and hard-break selections
- align mixed vertical tab decorations with text baselines
- align mixed baselines and normalize combined width forms
- preserve combined text spacing and source geometry
- compose hanging advances and respect actual inline fragment edges
- use array slices for fixed RGBA pixels
- validate snapshot ink against the actual canvas
- preserve bidi and break rules for trailing whitespace
- apply preserved whitespace hanging across line layout
- reject incomplete browser boundary captures
- preserve source order before float geometry retries
- justify legal character boundaries and unexpandable lines
- share normalized font selection queries
- bound adversarial shaping and preserve cross-style output
- preserve source markers inside shared shaping clusters
- make fixture regeneration independent of locale
- preserve CSS matching and bounded platform font identities
- preserve cluster geometry and linear line flow
- normalize all line layout inputs

### Other

- *(line)* skip edge-window reshape at unreachable break positions
- Merge main documentation and CI updates into ruby branch
- plan coordinated ruby implementation and verification
- specify source-preserving ruby formatting
- *(emoji)* verify real sequences, boundaries and fallback contracts
- define real emoji fixture and caller rendering plan
- demonstrate accessibility integration and add feature CI
- plan retained accessibility and optional AccessKit integration
- specify accessibility output and optional AccessKit integration
- plan retained paint styles and decoration verification
- specify retained text paint styles and source decoration output
- mark vertical implementation checks complete
- record completed vertical shaping task
- design vertical shaping and composition
- design and plan horizontal Japanese layout
- add fixed glyph snapshots and comparison reports
- plan snapshot rendering and report workflow
- define fixed glyph snapshot harness design
- Record effective Cargo build conditions for performance comparisons
- Add reproducible performance runner and validated baseline artifacts
- Add isolated timing, cold and allocation probes
- pin improved pre-wrap tab boundaries against Chrome
- document Chrome comparison and strict capture updates
- compare raw Chrome breaks and classified differences
- record fixed-font Chromium line boundaries
- add shared seeded browser comparison inputs
- add caller float integration and rollback harness
- define shared glyph paint and source region contracts
- use typed RGBA chunks for current Clippy
- record completed S3 local verification
- explain horizontal layout and hit geometry contracts
- verify horizontal layout and hit resource contracts
- specify horizontal layout and hit testing
- document real shaping and bounded context retention
- specify S2 text analysis and shaping implementation
- document fixture provenance and verify workspace in CI
- expose shared fixtures to development consumers
- add pinned multilingual font and text fixtures
- design reproducible shared development fixtures
- install Fontconfig development files for native builds
- design and plan S1 browser font layer
- verify line flow contracts and document APIs
- cache partial lines during float retries
- plan S0-B line box and flow control
- document current implementation and usage
- Keep hanging spaces already at the paragraph level in their box
- Drop unused Line widths and document glyph run order
- Test block-in-inline results of next_line
- Reuse the enclosing or last interned style before hashing
- Group inline box fragments of reordered lines in one pass
- Apply UAX #9 L1 to hanging spaces and tabs when reordering lines
- Keep inline box ends after bidi controls on the breaking line
- Sanitize style and edge values at build
- Add CI: fmt, clippy, tests, MSRV and wasm32 build
- Order inline box edges with their embedded content
- Derive inline box edge side from its direction
- Reorder line fragments for bidi and split inline boxes into pieces
- Fix inline box continuation at a leading close and bound Glyphs::get
- Add line fragments: glyph runs, inline boxes, atomics and anchors
- Normalize negative inline_start_offset in next_line
- Add greedy next_line with tokens, strut, indent and tab stops
- Build paragraphs: units, bidi levels, required baselines, RichText
- Add placeholder shaper with run-local pen positions
- Fix preserve-spaces handling and saturate DOM offsets
- Collapse white space across elements and build OffsetMapping
- Add ParagraphBuilder with incremental limit checks
- Add FontCollection stub with shared and document layers
- Reject fonts whose layout tables amplify through duplicate references
- Add node identity and style types
- Drop commit attribution lines from the plan
- Add fail-closed Limits and bounded warnings
- Fix unclosed code fence in plan Task 3
- Add writing modes and PhysicalConverter
- Add LayoutUnit fixed-point type
- Ignore local worktrees
- Add S0-A walking skeleton implementation plan
- Add S0 foundation design spec
