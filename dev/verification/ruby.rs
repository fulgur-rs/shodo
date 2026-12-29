use analysis::units::BreakClass;
use cuts::SafeCut;

// Model only fields read by the selected functions. Annotation lanes are empty.
struct PreparedRuby<'a> {
    units: std::ops::Range<usize>,
    cuts: &'a [Row],
    lanes: &'a [Lane],
}
#[derive(Clone, Copy)]
struct Row {
    unit: usize,
    lanes: &'static [usize],
}
struct Lane {
    paragraph: Paragraph,
}
struct Paragraph {
    data: Data,
}
struct Data {
    first_line: Option<FirstLine>,
}
struct FirstLine;
impl FirstLine {
    fn alternate_cursor(&self, _: u32) -> Option<usize> {
        unreachable!()
    }
}
fn visit() {}

fn base() -> [SafeCut; 3] {
    [0, 1, 2].map(|unit| SafeCut {
        unit,
        ordinal: unit,
        class: BreakClass::Allowed,
    })
}

#[kani::proof]
#[kani::unwind(6)]
fn normal_cuts() {
    let base = base();
    let n = kani::any_where(|n: &usize| (1..=3).contains(n));
    let count = cuts::count_spanned(&base[..n], &[], &[]);
    assert_eq!(count, n);
}

#[kani::proof]
#[kani::unwind(6)]
fn first_line_cuts() {
    let cursors = kani::any();
    let mut rows = [EMPTY; 3];
    let ruby = alternate(cursors, &mut rows);
    let matched = cursors.iter().any(|c| matches!(c, Some(0 | 2)));
    assert!(!ruby.cuts.is_empty());
    if !matched {
        assert_eq!(ruby.cuts.len(), 2);
        assert_eq!(ruby.cuts[0].unit, 0);
        assert_eq!(ruby.cuts[1].unit, 2);
    }
    kani::cover!(!matched, "unmatched container");
    kani::cover!(matched, "matched container");
}

const EMPTY: Row = Row {
    unit: 0,
    lanes: &[],
};

fn alternate(cursors: [Option<u32>; 3], rows: &mut [Row; 3]) -> PreparedRuby<'_> {
    let normal = PreparedRuby {
        units: 0..2,
        cuts: &[
            Row {
                unit: 0,
                lanes: &[],
            },
            Row {
                unit: 2,
                lanes: &[],
            },
        ],
        lanes: &[],
    };
    let expected = if cursors.iter().any(|c| matches!(c, Some(0 | 2))) {
        BreakClass::Allowed
    } else {
        BreakClass::Prohibited
    };
    let mut n = 0;
    source_matched_cuts(&base(), &[], &normal, &cursors, |unit, _, class| {
        assert_eq!(class, expected);
        rows[n] = Row { unit, lanes: &[] };
        n += 1;
    });
    PreparedRuby {
        units: 0..2,
        cuts: &rows[..n],
        lanes: &[],
    }
}
