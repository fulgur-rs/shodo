use std::{fs, path::Path};
use syn::{
    BinOp, Expr, File, Item, Macro, UnOp,
    spanned::Spanned,
    visit::{self, Visit},
};

fn parse(path: &Path) -> File {
    syn::parse_file(&fs::read_to_string(path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// Preserve the original source, including cfg attributes and macro bodies.
fn extract(file: &str, name: &str) -> String {
    let source = fs::read_to_string(file).unwrap();
    let tree = syn::parse_file(&source).unwrap();
    let item = tree
        .items
        .iter()
        .find(|item| match item {
            Item::Fn(f) => f.sig.ident == name,
            Item::Enum(e) => e.ident == name,
            _ => false,
        })
        .unwrap_or_else(|| panic!("missing {name} in {file}"));
    source[item.span().byte_range()].to_owned()
}

fn harness() {
    let root = Path::new("crates/shodo/src").canonicalize().unwrap();
    println!("#![allow(dead_code)]");
    println!(
        "mod analysis {{ pub mod units {{ {} }} }}",
        extract("crates/shodo/src/analysis/units.rs", "BreakClass")
    );
    println!("#[path = {:?}] mod cuts;", root.join("ruby/cuts.rs"));
    println!(
        "{}",
        extract("crates/shodo/src/ruby/index.rs", "source_matched_cuts")
    );
    println!("mod prepare {{ pub(super) use super::PreparedRuby; }}");
    println!(
        "mod measure {{ {} }}",
        extract("crates/shodo/src/ruby/measure.rs", "cut_at_or_after")
    );
    println!(
        "mod memo {{ {} {} {} }}",
        extract("crates/shodo/src/ruby/memo.rs", "settled_from"),
        extract("crates/shodo/src/ruby/memo.rs", "extend"),
        include_str!("../consumers.rs")
    );
    println!("{}", include_str!("../ruby.rs"));
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("harness") {
        harness();
    } else {
        inventory(Path::new("crates/shodo/src"));
    }
}

fn inventory(path: &Path) {
    let mut entries: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for file in entries {
        let name = file.file_name().unwrap().to_str().unwrap();
        if name == "test_support"
            || name == "tests"
            || name == "tests.rs"
            || name.ends_with("_tests.rs")
        {
            continue;
        }
        if file.is_dir() {
            inventory(&file);
        } else if name.ends_with(".rs") {
            Scan(&file).visit_file(&parse(&file));
        }
    }
}

struct Scan<'a>(&'a Path);

impl Scan<'_> {
    fn report(&self, node: &impl Spanned, kind: &str) {
        let loc = node.span().start();
        println!(
            "{}:{}:{}\t{kind}",
            self.0.display(),
            loc.line,
            loc.column + 1
        );
    }
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg")
                && a.parse_args::<syn::Ident>().is_ok_and(|id| id == "test"))
    })
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        let attrs = match item {
            Item::Fn(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Const(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            _ => return visit::visit_item(self, item),
        };
        if !test_only(attrs) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if !test_only(&f.attrs) {
            visit::visit_impl_item_fn(self, f);
        }
    }

    fn visit_macro(&mut self, m: &'ast Macro) {
        let name = m.path.segments.last().unwrap().ident.to_string();
        match name.as_str() {
            "panic" | "unreachable" | "todo" | "unimplemented" => self.report(m, "panic"),
            "assert" | "assert_eq" | "assert_ne" => self.report(m, "assert"),
            "debug_assert" | "debug_assert_eq" | "debug_assert_ne" => {
                self.report(m, "debug_assert")
            }
            _ => (),
        }
        // Macro inputs are token streams, not necessarily Rust expressions.
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        use BinOp::*;
        match expr {
            Expr::Index(i) => self.report(
                &i.index,
                if matches!(*i.index, Expr::Range(_)) {
                    "slice"
                } else {
                    "index"
                },
            ),
            Expr::MethodCall(m) => match m.method.to_string().as_str() {
                "unwrap" | "unwrap_err" | "expect" | "expect_err" => {
                    self.report(&m.method, "unwrap/expect")
                }
                "split_at" | "split_at_mut" | "remove" | "swap_remove" | "copy_from_slice"
                | "drain" | "clamp" | "chunks" | "windows" | "next_power_of_two" => {
                    self.report(&m.method, "precondition")
                }
                _ => (),
            },
            Expr::Binary(b)
                if matches!(
                    b.op,
                    Add(_)
                        | Sub(_)
                        | Mul(_)
                        | Div(_)
                        | Rem(_)
                        | Shl(_)
                        | Shr(_)
                        | AddAssign(_)
                        | SubAssign(_)
                        | MulAssign(_)
                        | DivAssign(_)
                        | RemAssign(_)
                        | ShlAssign(_)
                        | ShrAssign(_)
                ) =>
            {
                self.report(&b.op, "arithmetic")
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => self.report(&u.op, "arithmetic"),
            _ => (),
        }
        visit::visit_expr(self, expr);
    }
}
