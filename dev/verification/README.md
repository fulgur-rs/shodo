# Panic inventory and bounded verification

Run from the repository root. This standalone workspace adds no dependencies to shodo.

## Inventory

```sh
export TMPDIR="$HOME/tmp"
mkdir -p "$TMPDIR"
cargo run --locked --quiet --manifest-path dev/verification/Cargo.toml > "$TMPDIR/shodo-sites.tsv"
cut -f2 "$TMPDIR/shodo-sites.tsv" | sort | uniq -c
```

Each row gives a source location (one-based line and column) and a syntax category.
The scan walks Rust files under `crates/shodo/src`, skipping tests directories,
`test_support`, `tests.rs`, `*_tests.rs` and common `#[cfg(test)]` items.
It does not expand macros, resolve types, evaluate arbitrary cfg expressions,
inspect dependencies or decide reachability. It counts floating point and
overloaded arithmetic too. Method names are a shortlist, not an exhaustive
list of standard library preconditions. A range variable appears as an index.
Multiple candidates can belong to one expression.

The scan found 5,314 candidates on bee3be4 with these fixes. This is a
syntax count. It includes sites that have been reviewed or verified.

| Category | Sites |
| --- | ---: |
| Arithmetic | 2,978 |
| Index | 1,813 |
| Explicit range slice | 227 |
| unwrap/expect | 152 |
| Selected method preconditions | 79 |
| Debug assertion | 46 |
| Explicit panic or unreachable macro | 15 |
| Assertion | 4 |

## Ruby model

```sh
cargo install --locked kani-verifier --version 0.69.0
cargo kani setup
dev/verification/check.sh
```

The generator includes the production cuts module and extracts the original
BreakClass, source_matched_cuts, settled_from, extend and cut_at_or_after
definitions with syn. The model replaces the paragraph graph with field
projections and records emitted rows directly. It excludes lane handling,
allocation by PairedBuilder, source cursor construction, and the caller's
decision to visit a container. The no-op visit hook matches non-test builds.
Changing those boundaries requires reviewing the model.

Kani 0.69.0 with CBMC 6.11.0 on x86_64 Linux, unwind bound 6, with the
fixes applied to bee3be4. All three harnesses passed locally, including both
coverage goals. The PR workflow runs these same properties.

* `normal_cuts` checks that count_spanned counts every cut in any nonempty
  prefix of the three allowed base cuts at units 0, 1, 2, with no lanes.
* `first_line_cuts` checks all triples of optional u32 cursor values for
  those three base cuts and normal rows at 0 and 2. Without a match, the
  result contains both endpoints and prohibits breaks there. Matched rows
  keep the allowed class. Coverage checks exercise both paths.
* `alternate_consumers` feeds the generated rows to settled_from and extend
  without assuming any minimum row count. For every usize probe, settled_from
  returns the container end and extend stays between the probe and the
  larger of the probe and container end.

The historical diagnostic harnesses detected subtraction overflow in both
consumers before the fix. In the current model the unchecked lookup runs
inside extend. The public regression tests also exercise a visible reading
outside the zero-lane model.

```sh
cargo test -p shodo-harness --test layout_boundaries
```

## Findings at 877d4e0

The local public API reproducer in `dev/fuzz/artifacts/public-api-repro.rs`
is untracked and is not required by this tool. Its debug build used the
default features, fixture emoji fonts and widths 0, 1 and 20. Of nine cases,
three panicked. The other six completed.

| Location | Evidence | Condition |
| --- | --- | --- |
| output/glyphs.rs:593 | Public API, emph | Emphasis on U+2067, empty pen array in overflow_rect |
| output/line.rs:626 | Public API, tcy2 | Vertical combined ruby, missing combination shift |
| ruby/memo.rs:354 | Public API, memo2 and bounded counterexample | Empty cut list in settled_from |
| ruby/measure.rs:139 | Model only | Empty cut list in cut_at_or_after |

The model permits cursor triples that may be impossible to construct through
the public API. On bee3be4 before the fix, the memo2 input produced no cursor
mapping at either endpoint of the alternate ruby (units 1 and 31). The
fallback now records both endpoints for measurement with prohibited breaks.
This prevents both consumers from receiving an empty list in this case.
