//! Crate docs with a link to [`Shape`] and [Vec].
#![allow(dead_code, unused)]

use std::collections::HashMap;
use std::fmt::{self, Debug, Display};

/// A shape. See [`Shape::area`] and [docs](https://doc.rust-lang.org).
///
/// # Examples
///
/// ```
/// let s = hl::Shape::default();
/// assert_eq!(s.area(), 0.0);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[must_use = "shapes are for use"]
pub struct Shape<'a, T: Clone, const N: usize> {
    pub name: &'a str,
    items: [Option<T>; N],
    mut_count: u32,
}

/* outer /* nested */ still comment */
static GLOBAL: u32 = 0xFF_u32;
static mut COUNTER: usize = 1_000usize;
const MAX_LEN: f64 = 1.5e3_f64;

pub trait Area {
    type Output;
    const SIDES: u8 = 4;
    fn area(&self) -> f64;
    fn named() -> &'static str where Self: Sized { "area" }
}

enum Kind { Round, Square { side: f32 }, Poly(u8) }

impl<'a, T: Clone, const N: usize> Area for Shape<'a, T, N> {
    type Output = f64;
    fn area(&self) -> f64 { self.mut_count as f64 * MAX_LEN }
}

macro_rules! square {
    ($x:expr $(, $rest:ident)*) => {{ let y = $x; y * y }};
}

fn show(x: impl Display, y: &dyn Debug, mut z: i32) -> impl Iterator<Item = char> {
    z += 1;
    let raw = r#"raw "str" \n"#;
    let bytes = b"bytes\x00";
    let rawb = br"ab\n";
    let cstr = c"hello\n";
    let ch = 'x';
    let nl = '\n';
    let byte = b'a';
    println!("{x} {y:?} {:>width$} {0} {{}}\n", z, width = 5);
    let msg = format!("total {}", square!(z));
    raw.chars()
}

async fn fetch(url: &str) -> Result<String, Box<dyn std::error::Error>> {
    let body = other(url).await?;
    Ok(body)
}
async fn other(u: &str) -> Result<String, std::io::Error> { Ok(u.to_owned()) }

unsafe fn danger(p: *const u8) -> u8 { unsafe { *p } }

#[cfg(feature = "extra")]
fn disabled(a: u32) -> u32 { a + 1 }

fn lets(v: Option<Option<i32>>, kind: Kind) -> i32 {
    let Some(inner) = v else { return 0 };
    if let Some(n) = inner && let Kind::Poly(k) = kind && n > 3 {
        return n;
    }
    let mut sum = 0;
    'outer: for i in 0..10 {
        loop {
            if i == 5 { break 'outer; }
            sum += i;
            continue 'outer;
        }
    }
    let add = |a: i32, b| a + b;
    let b = true;
    let total = add(sum, 2);
    unsafe { COUNTER += 1; danger(&0u8); }
    let mut map: HashMap<String, Vec<u8>> = HashMap::new();
    map.insert("k".into(), vec![1, 2]);
    map.iter().map(|(k, v)| k.len()).sum::<usize>() as i32
}

mod inner {
    pub(crate) fn helper() {}
    pub use super::Shape as Renamed;
}

#[test]
fn works() { inner::helper(); crate::inner::helper(); assert!(true, "never {}", 1); }

union Bits { a: u32, b: f32 }
type Alias = Result<u8, ()>;
fn main() { let r#type = 1; dbg!(r#type); let x: Alias = Ok(1); matches!(x, Ok(n) if n > 0); }

struct Router;
impl Router {
    fn route(self, path: &str, handler: u8) -> Self { self }
}
#[allow(clippy::all, unused_mut)]
#[cfg_attr(test, derive(Debug))]
struct Page {
    #[deprecated(since = "1.0", note = "a")]
    old: [u8; 4],
}
fn routes(rows: &[u8]) -> Router {
    let all = "SELECT a FROM books";
    Router.route("/books/{id}/{*rest}", rows[0]).route("/old/:id", rows[1])
}
