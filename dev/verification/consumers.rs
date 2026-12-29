// Exercise both consumers directly, with no assumption on the emitted count.
#[kani::proof]
#[kani::unwind(6)]
fn alternate_consumers() {
    let mut rows = [super::EMPTY; 3];
    let ruby = super::alternate(kani::any(), &mut rows);
    let through = kani::any();
    assert_eq!(settled_from(&ruby), ruby.units.end);
    let next = extend(&ruby, through);
    assert!(through <= next && next <= through.max(ruby.units.end));
}
