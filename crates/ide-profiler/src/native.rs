//! Native `perf` samples in source terms. Rust and C++ names are demangled. In the program's own binaries (anything
//! outside the system's library directories) the DWARF debug info turns an address into the functions inlined there,
//! each with its source file and line, so that a frame opens its source.

use crate::tree::FrameKey;
use object::{Object, ObjectSection, ObjectSymbol};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

type Reader = gimli::EndianRcSlice<gimli::RunTimeEndian>;

/// Where a Linux system keeps binaries the user did not build: their frames keep perf's names.
const SYSTEM: [&str; 7] = ["/usr/", "/lib/", "/lib32/", "/lib64/", "/snap/", "/nix/store/", "/opt/"];

/// A demangled `name` (Rust v0 and legacy without the hash, C++), or `name` itself.
pub(crate) fn demangle(name: &str) -> String {
    // perf prints versioned glibc symbols (`__libc_start_main@@GLIBC_2.34`) as they are.
    addr2line::demangle_auto(Cow::Borrowed(name), None).into_owned()
}

struct Binary {
    /// `None` without debug info.
    context: Option<addr2line::Context<Reader>>,
    /// Mangled name → address.
    symbols: HashMap<String, u64>,
}

impl Binary {
    fn load(path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        let file = object::File::parse(&*data).ok()?;
        let symbols = file
            .symbols()
            .chain(file.dynamic_symbols())
            .filter(|s| s.address() != 0)
            .filter_map(|s| Some((s.name().ok()?.to_owned(), s.address())))
            .collect();
        let endian = if file.is_little_endian() { gimli::RunTimeEndian::Little } else { gimli::RunTimeEndian::Big };
        let has_debug = file.section_by_name(".debug_info").is_some_and(|s| s.size() > 0);
        let context = has_debug
            .then(|| {
                let dwarf = gimli::Dwarf::load(|id| -> Result<Reader, gimli::Error> {
                    let bytes = file.section_by_name(id.name()).and_then(|s| s.uncompressed_data().ok());
                    let bytes: Rc<[u8]> = bytes.map_or_else(|| Rc::from(&[][..]), |b| Rc::from(&*b));
                    Ok(gimli::EndianRcSlice::new(bytes, endian))
                })
                .ok()?;
                addr2line::Context::from_dwarf(dwarf).ok()
            })
            .flatten();
        Some(Self { context, symbols })
    }

    /// The functions at `probe`, outermost first, each with the line (0-based) of its `fn` when the debug info has it,
    /// else the line it is on at `probe`.
    fn frames(&self, probe: u64) -> Vec<FrameKey> {
        let Some(context) = &self.context else { return Vec::new() };
        let unit = context.find_dwarf_and_unit(probe).skip_all_loads();
        let mut frames = Vec::new();
        if let Ok(mut iter) = context.find_frames(probe).skip_all_loads() {
            while let Ok(Some(frame)) = iter.next() {
                let Some(function) = frame.function.as_ref() else { continue };
                let Ok(name) = function.demangle() else { continue };
                let (file, line) = frame.location.map_or((None, None), |l| (l.file, l.line));
                let declared = frame.dw_die_offset.zip(unit).and_then(|(offset, unit)| declared_line(unit, offset));
                frames.push(FrameKey {
                    name: name.into_owned(),
                    // Inlined standard library code names `/rustc/<hash>/library/…`, which is not on this machine.
                    file: file.map(PathBuf::from).filter(|p| p.is_file()),
                    line: declared.or_else(|| line.map(|l| l.saturating_sub(1))),
                    ..FrameKey::named("")
                });
            }
        }
        frames.reverse();
        frames
    }

    fn line_of(&self, address: u64) -> Option<u32> {
        let location = self.context.as_ref()?.find_location(address).ok()??;
        location.line.map(|l| l.saturating_sub(1))
    }
}

/// The line (0-based) of the function DIE at `offset`, through the declaration an inlined copy or a method's body
/// refers to.
fn declared_line(unit: gimli::UnitRef<'_, Reader>, mut offset: gimli::UnitOffset) -> Option<u32> {
    for _ in 0..4 {
        let die = unit.entry(offset).ok()?;
        if let Some(line) = die.attr_value(gimli::DW_AT_decl_line).and_then(|v| v.udata_value()) {
            return u32::try_from(line).ok()?.checked_sub(1);
        }
        let origin =
            die.attr_value(gimli::DW_AT_abstract_origin).or_else(|| die.attr_value(gimli::DW_AT_specification));
        offset = match origin? {
            gimli::AttributeValue::UnitRef(at) => at,
            _ => return None,
        };
    }
    None
}

/// Symbols of the binaries a perf recording samples, read once each.
#[derive(Default)]
pub(crate) struct Symbols {
    binaries: HashMap<String, Option<Binary>>,
    /// The frames of each `(dso, symbol, offset, caller)` already looked up.
    frames: HashMap<(String, String, u64, bool), Vec<FrameKey>>,
    /// The folder the profiled program was started in: binaries under it are the program's own, wherever it is.
    project: Option<PathBuf>,
    /// The program's own binaries that have no debug info: their frames have no source.
    pub without_debug_info: BTreeSet<PathBuf>,
}

impl Symbols {
    pub fn for_project(project: &Path) -> Self {
        Self { project: Some(project.to_path_buf()), ..Self::default() }
    }

    /// A binary the user did not build, whose frames keep perf's names.
    fn is_system(&self, dso: &str) -> bool {
        let own = self.project.as_ref().is_some_and(|p| Path::new(dso).starts_with(p))
            || dso.contains("/target/debug/")
            || dso.contains("/target/release/");
        !own && SYSTEM.iter().any(|s| dso.starts_with(s))
    }

    fn binary(&mut self, dso: &str) -> Option<&Binary> {
        if !dso.starts_with('/') || self.is_system(dso) {
            return None;
        }
        let without = &mut self.without_debug_info;
        self.binaries
            .entry(dso.to_owned())
            .or_insert_with(|| {
                let binary = Binary::load(Path::new(dso))?;
                if binary.context.is_none() {
                    without.insert(PathBuf::from(dso));
                }
                Some(binary)
            })
            .as_ref()
    }

    /// The frames of `symbol+offset` in `dso`, outermost first. `caller` is set for every frame but the sampled one:
    /// its address is where the call returns to, one past the call.
    pub fn frames(&mut self, symbol: &str, offset: u64, dso: &str, caller: bool) -> Vec<FrameKey> {
        let key = (dso.to_owned(), symbol.to_owned(), offset, caller);
        if let Some(frames) = self.frames.get(&key) {
            return frames.clone();
        }
        let frames = self.look_up(symbol, offset, dso, caller);
        self.frames.insert(key, frames.clone());
        frames
    }

    fn look_up(&mut self, symbol: &str, offset: u64, dso: &str, caller: bool) -> Vec<FrameKey> {
        let named = || vec![FrameKey::named(demangle(symbol))];
        let Some(binary) = self.binary(dso) else { return named() };
        let Some(&start) = binary.symbols.get(symbol) else { return named() };
        let probe = start + offset - u64::from(caller && offset > 0);
        let mut frames = binary.frames(probe);
        if frames.is_empty() {
            return named();
        }
        // The function the symbol is: no later than its entry, which is its `fn` line (the debug info may not declare it).
        if let Some(entry) = binary.line_of(start) {
            frames[0].line = Some(frames[0].line.map_or(entry, |l| l.min(entry)));
        }
        frames
    }
}

/// One line per function: frames of a function sampled at several places in it would otherwise be different frames.
/// The first line seen in it is the nearest to its start (for a function not inlined, its entry: the `fn` line).
pub(crate) fn one_line_per_function(samples: &mut [Vec<FrameKey>]) {
    let mut first: HashMap<(String, PathBuf), u32> = HashMap::new();
    for frame in samples.iter().flatten() {
        if let (Some(file), Some(line)) = (&frame.file, frame.line) {
            let at = first.entry((frame.name.clone(), file.clone())).or_insert(line);
            *at = (*at).min(line);
        }
    }
    for frame in samples.iter_mut().flatten() {
        if let Some(file) = &frame.file {
            frame.line = first.get(&(frame.name.clone(), file.clone())).copied();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Symbols, demangle, one_line_per_function};
    use crate::tree::FrameKey;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_project_binary_under_a_system_folder_keeps_its_debug_info() {
        let symbols = Symbols::for_project(Path::new("/opt/work/demo"));
        assert!(!symbols.is_system("/opt/work/demo/target/debug/demo"));
        assert!(symbols.is_system("/opt/vendor/lib/libfoo.so"));
        assert!(symbols.is_system("/usr/lib/x86_64-linux-gnu/libc.so.6"));
        assert!(!Symbols::default().is_system("/opt/work/demo/target/release/demo"), "a cargo build's output");
    }

    #[test]
    fn a_probe_is_looked_up_once() {
        let exe = std::env::current_exe().unwrap();
        let dso = exe.to_string_lossy();
        let mut symbols = Symbols::default();
        let symbol = symbols
            .binary(&dso)
            .and_then(|b| b.symbols.keys().find(|s| s.contains("a_probe_is_looked_up_once")).cloned());
        let Some(symbol) = symbol else {
            return ide_core::needs::skipped("symbols", "this test binary has no symbols");
        };
        let first = symbols.frames(&symbol, 4, &dso, true);
        assert_eq!(symbols.frames(&symbol, 4, &dso, true), first);
        assert_eq!(symbols.frames.len(), 1);
    }

    #[test]
    fn rust_and_cpp_names_are_demangled() {
        assert_eq!(demangle("_RNvCs8HdIkXxg8xs_3hot4main"), "hot::main");
        assert_eq!(demangle("_ZN3hot4work17h0123456789abcdefE"), "hot::work");
        assert_eq!(demangle("_ZN3foo3barEi"), "foo::bar(int)");
        assert_eq!(demangle("__libc_start_main@@GLIBC_2.34"), "__libc_start_main@@GLIBC_2.34");
        assert_eq!(demangle("[unknown]"), "[unknown]");
    }

    #[test]
    fn a_function_keeps_the_first_of_its_lines() {
        let at = |name: &str, line| FrameKey {
            file: Some(PathBuf::from("/p/src/main.rs")),
            line: Some(line),
            ..FrameKey::named(name)
        };
        let mut samples = vec![vec![at("main", 9), at("work", 4)], vec![at("main", 9), at("work", 2)]];
        one_line_per_function(&mut samples);
        assert_eq!(samples[0], samples[1]);
        assert_eq!(samples[0][1].line, Some(2));
    }
}
