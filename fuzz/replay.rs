//! Replays the saved inputs of the fuzz targets on the stable toolchain. Every crate with targets includes this file
//! in its tests, so that `cargo test` keeps every input that once broke a reader.

use std::path::Path;

type Target = fn(&[u8]);

/// Runs each target over `fuzz/seeds/<name>` and `fuzz/regressions/<name>`. An input that overflows the stack ends the
/// test process: `--nocapture` shows its name.
pub fn replay(targets: &[(&str, Target)]) {
    let fuzz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz");
    for (name, target) in targets {
        let mut inputs = Vec::new();
        for kind in ["seeds", "regressions"] {
            let Ok(entries) = std::fs::read_dir(fuzz.join(kind).join(name)) else { continue };
            inputs.extend(entries.map(|entry| entry.unwrap().path()));
        }
        inputs.sort();
        assert!(!inputs.is_empty(), "{name} has no saved input in fuzz/seeds");
        for input in inputs {
            println!("{name}: {}", input.display());
            target(&std::fs::read(&input).unwrap());
        }
    }
}

/// What opens and closes a level in one of the texts the targets read.
const LEVELS: [(&str, &str); 20] = [
    ("[", "]"),
    ("{", "}"),
    ("(", ")"),
    ("{\"a\":", "}"),
    ("{a: ", "}"),
    ("[{", "}]"),
    ("<a>", "</a>"),
    ("<!--", "-->"),
    ("/*", "*/"),
    ("a {\n", "}\n"),
    ("message a {\n", "}\n"),
    ("${a:-", "}"),
    ("$(", ")"),
    ("BEGIN ", "END; "),
    ("CASE WHEN ", " END"),
    ("SELECT (", ")"),
    ("- ", "\n"),
    ("> ", "\n"),
    ("!", ""),
    ("*", "*"),
];
/// What a reader with a limit still takes, and more than `SMALL_STACK` holds.
const DEEP: [usize; 2] = [90, 1_500];
/// Half of a worker thread's: the text can stay short, and the test quick.
const SMALL_STACK: usize = 1024 * 1024;

/// Runs each target over deeply nested text, closed and not: mutation seldom builds that, and a reader that calls
/// itself for each level overflows the stack on it. The number says how many formats the first byte picks from; none
/// when the target has no such byte.
#[allow(dead_code)]
pub fn nested(targets: &'static [(&str, Target, u8)]) {
    let start = |(name, target, formats): &'static (&str, Target, u8)| {
        let run = || nested_in(name, *target, *formats);
        std::thread::Builder::new().stack_size(SMALL_STACK).spawn(run).unwrap()
    };
    let running: Vec<_> = targets.iter().map(start).collect();
    running.into_iter().for_each(|thread| thread.join().unwrap());
}

fn nested_in(name: &str, target: Target, formats: u8) {
    let picks: Vec<Vec<u8>> = if formats == 0 { vec![vec![]] } else { (0..formats).map(|f| vec![f]).collect() };
    for pick in picks {
        for (open, close) in LEVELS {
            println!("{name}: {pick:?} {open:?}");
            for levels in DEEP {
                let opened = [&pick, open.repeat(levels).as_bytes()].concat();
                target(&opened);
                target(&[&opened, b"1".as_slice(), close.repeat(levels).as_bytes()].concat());
            }
        }
    }
}
