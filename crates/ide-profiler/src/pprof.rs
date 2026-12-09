//! Go pprof profiles (`go test -cpuprofile` / `-memprofile`, `net/http/pprof`, `go tool pprof -proto`):
//! a gzip-compressed (or plain) `perftools.profiles.Profile` protobuf.
//!
//! A sample lists its locations leaf first; a location lists its lines innermost (inlined) first.
//! CPU profiles weigh by `cpu` nanoseconds (shown as ms), heap profiles by `alloc_space` bytes.

use crate::tree::{FrameKey, TreeBuilder};
use crate::{Profile, ProfileMode};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Whether `bytes` look like a pprof profile: gzip data, or a protobuf (its fields in any order) that decodes as
/// one: sample types, and a string table that starts with the empty string.
pub(crate) fn looks_like_pprof(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
        || (bytes.len() as u64 <= MAX_EXPANDED
            && decode(bytes).is_ok_and(|p| !p.types.is_empty() && p.strings.first().is_some_and(String::is_empty)))
}

/// A protobuf field: number and value (varint, or the bytes of a length-delimited field).
enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

struct Fields<'a> {
    buf: &'a [u8],
}

fn varint(buf: &mut &[u8]) -> Result<u64, String> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = buf.split_first().ok_or("truncated varint")?;
        *buf = rest;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("varint too long".into())
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u64, Value<'a>), String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.buf.is_empty() {
            return None;
        }
        let field = (|| {
            let key = varint(&mut self.buf)?;
            let value = match key & 7 {
                0 => Value::Int(varint(&mut self.buf)?),
                1 => {
                    let (v, rest) = self.buf.split_at_checked(8).ok_or("truncated fixed64")?;
                    self.buf = rest;
                    Value::Int(u64::from_le_bytes(v.try_into().unwrap_or_default()))
                }
                2 => {
                    let len = usize::try_from(varint(&mut self.buf)?).map_err(|_| "length too large")?;
                    let (v, rest) = self.buf.split_at_checked(len).ok_or("truncated field")?;
                    self.buf = rest;
                    Value::Bytes(v)
                }
                5 => {
                    let (v, rest) = self.buf.split_at_checked(4).ok_or("truncated fixed32")?;
                    self.buf = rest;
                    Value::Int(u64::from(u32::from_le_bytes(v.try_into().unwrap_or_default())))
                }
                w => return Err(format!("unknown wire type {w}")),
            };
            Ok((key >> 3, value))
        })();
        if field.is_err() {
            self.buf = &[];
        }
        Some(field)
    }
}

fn fields(buf: &[u8]) -> Fields<'_> {
    Fields { buf }
}

/// A repeated integer field, packed or not.
fn push_ints(out: &mut Vec<u64>, value: Value<'_>) -> Result<(), String> {
    match value {
        Value::Int(v) => out.push(v),
        Value::Bytes(mut b) => {
            while !b.is_empty() {
                out.push(varint(&mut b)?);
            }
        }
    }
    Ok(())
}

fn int(value: Value<'_>) -> u64 {
    match value {
        Value::Int(v) => v,
        Value::Bytes(_) => 0,
    }
}

#[derive(Default)]
struct Decoded {
    /// (type, unit) string indices of each sample value.
    types: Vec<(u64, u64)>,
    samples: Vec<(Vec<u64>, Vec<i64>)>,
    /// Location id → its address and (function id, 1-based line) pairs, innermost first.
    locations: HashMap<u64, (u64, Vec<(u64, i64)>)>,
    /// Function id → (name, file) string indices.
    functions: HashMap<u64, (u64, u64)>,
    strings: Vec<String>,
    default_type: u64,
}

fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    let mut p = Decoded::default();
    for field in fields(bytes) {
        match field? {
            (1, Value::Bytes(b)) => {
                let (mut t, mut u) = (0, 0);
                for f in fields(b) {
                    match f? {
                        (1, v) => t = int(v),
                        (2, v) => u = int(v),
                        _ => {}
                    }
                }
                p.types.push((t, u));
            }
            (2, Value::Bytes(b)) => {
                let (mut locs, mut values) = (Vec::new(), Vec::new());
                for f in fields(b) {
                    match f? {
                        (1, v) => push_ints(&mut locs, v)?,
                        (2, v) => push_ints(&mut values, v)?,
                        _ => {}
                    }
                }
                p.samples.push((locs, values.into_iter().map(|v| v as i64).collect()));
            }
            (4, Value::Bytes(b)) => {
                let (mut id, mut address, mut lines) = (0, 0, Vec::new());
                for f in fields(b) {
                    match f? {
                        (1, v) => id = int(v),
                        (3, v) => address = int(v),
                        (4, Value::Bytes(l)) => {
                            let (mut function, mut line) = (0, 0);
                            for f in fields(l) {
                                match f? {
                                    (1, v) => function = int(v),
                                    (2, v) => line = int(v) as i64,
                                    _ => {}
                                }
                            }
                            lines.push((function, line));
                        }
                        _ => {}
                    }
                }
                p.locations.insert(id, (address, lines));
            }
            (5, Value::Bytes(b)) => {
                let (mut id, mut name, mut file) = (0, 0, 0);
                for f in fields(b) {
                    match f? {
                        (1, v) => id = int(v),
                        (2, v) => name = int(v),
                        (4, v) => file = int(v),
                        _ => {}
                    }
                }
                p.functions.insert(id, (name, file));
            }
            (6, Value::Bytes(b)) => p.strings.push(String::from_utf8_lossy(b).into_owned()),
            (14, v) => p.default_type = int(v),
            _ => {}
        }
    }
    Ok(p)
}

const MAX_EXPANDED: u64 = 512 << 20;

fn gunzip(bytes: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut plain = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes).take(limit + 1).read_to_end(&mut plain).map_err(|e| e.to_string())?;
    if plain.len() as u64 > limit {
        return Err("the profile is too large".into());
    }
    Ok(plain)
}

/// Reads a pprof profile. Source files that don't exist here (a profile from another machine) are dropped.
pub(crate) fn read(bytes: &[u8], profiler: &str) -> Result<Profile, String> {
    let plain;
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        plain = gunzip(bytes, MAX_EXPANDED)?;
        &plain[..]
    } else {
        bytes
    };
    let p = decode(bytes)?;
    if p.types.is_empty() {
        return Err("no sample types".into());
    }
    let s = |i: u64| p.strings.get(i as usize).map(String::as_str).unwrap_or_default();
    let names: Vec<(&str, &str)> = p.types.iter().map(|(t, u)| (s(*t), s(*u))).collect();
    let find = |t: &str| names.iter().position(|(n, _)| *n == t);
    // CPU: `cpu`; heap: `alloc_space` (what the allocation flame graph shows); otherwise the default
    // sample type, else the last one (pprof's own choice).
    let (index, mode) = if let Some(i) = find("cpu") {
        (i, ProfileMode::Cpu)
    } else if let Some(i) = find("alloc_space") {
        (i, ProfileMode::Allocations)
    } else if let Some(i) = find("inuse_space") {
        (i, ProfileMode::LiveObjects)
    } else {
        let i = names.iter().position(|(n, _)| *n == s(p.default_type) && p.default_type != 0);
        (i.unwrap_or(names.len() - 1), ProfileMode::Cpu)
    };
    let (scale, unit) = match names[index].1 {
        "nanoseconds" => (1e-6, "ms"),
        "microseconds" => (1e-3, "ms"),
        "milliseconds" => (1.0, "ms"),
        "bytes" => (1.0, "bytes"),
        _ => (1.0, "samples"),
    };
    let mut files: HashMap<u64, Option<PathBuf>> = HashMap::new();
    let mut b = TreeBuilder::new();
    for (locations, values) in &p.samples {
        let Some(&weight) = values.get(index).filter(|w| **w > 0) else { continue };
        let mut stack = Vec::new();
        for id in locations.iter().rev() {
            let (address, lines) = p.locations.get(id).map_or((0, &[][..]), |(a, l)| (*a, &l[..]));
            // An unsymbolized location (native code) is its address.
            let unnamed = || format!("0x{:x}", if address != 0 { address } else { *id });
            if lines.is_empty() {
                stack.push(FrameKey::named(unnamed()));
            }
            for &(function, line) in lines.iter().rev() {
                let (name, file) = p.functions.get(&function).copied().unwrap_or_default();
                let file = files
                    .entry(file)
                    .or_insert_with(|| Some(PathBuf::from(s(file))).filter(|f| f.is_absolute() && f.is_file()))
                    .clone();
                let line = file.as_ref().and(u32::try_from(line - 1).ok());
                let name = if s(name).is_empty() { unnamed() } else { s(name).to_owned() };
                stack.push(FrameKey { name, file, line, ..FrameKey::named("") });
            }
        }
        b.add_stack(stack, weight as f64 * scale);
    }
    if b.is_empty() {
        return Err("no samples".into());
    }
    Ok(b.finish(profiler, unit, mode))
}

/// Whether `path` is named like a pprof file.
pub(crate) fn named_like_pprof(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name.ends_with(".pprof") || name.ends_with(".pb.gz") || name.ends_with(".pb")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(field: u64, wire: u64) -> u8 {
        (field << 3 | wire) as u8
    }

    fn bytes(field: u64, b: &[u8]) -> Vec<u8> {
        let mut out = vec![key(field, 2), b.len() as u8];
        out.extend_from_slice(b);
        out
    }

    fn ints(field: u64, values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|v| [key(field, 0), *v as u8]).collect()
    }

    /// A CPU profile: `main → work` (inlined `helper` inside `work`) for 3 ms, `main` alone for 1 ms.
    fn profile(file: &str) -> Vec<u8> {
        // Sample types first, as Go writes them; the string table last.
        let mut p = bytes(1, &[ints(1, &[1]), ints(2, &[2])].concat());
        p.extend(bytes(1, &[ints(1, &[3]), ints(2, &[4])].concat()));
        // Packed location ids, plain values (both encodings are valid).
        let mut s1 = bytes(1, &[2, 1]);
        s1.extend(ints(2, &[3]));
        s1.extend([key(2, 0), 0xc0, 0x8d, 0xb7, 0x01]); // 3_000_000
        p.extend(bytes(2, &s1));
        let mut s2 = bytes(1, &[1]);
        s2.extend(ints(2, &[1]));
        s2.extend([key(2, 0), 0xc0, 0x84, 0x3d]); // 1_000_000
        p.extend(bytes(2, &s2));
        let line = |f: u64, n: u64| bytes(4, &[ints(1, &[f]), ints(2, &[n])].concat());
        p.extend(bytes(4, &[ints(1, &[1]), line(1, 10)].concat()));
        let mut l2 = ints(1, &[2]);
        l2.extend(line(3, 20)); // innermost: helper (inlined)
        l2.extend(line(2, 5)); // work
        p.extend(bytes(4, &l2));
        for (id, name) in [(1, 5), (2, 6), (3, 7)] {
            p.extend(bytes(
                5,
                &ints(1, &[id]).into_iter().chain(ints(2, &[name])).chain(ints(4, &[8])).collect::<Vec<_>>(),
            ));
        }
        for s in ["", "samples", "count", "cpu", "nanoseconds", "main.main", "main.work", "main.helper", file] {
            p.extend(bytes(6, s.as_bytes()));
        }
        p
    }

    #[test]
    fn a_gzip_larger_than_the_limit_is_refused() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&[0; 1000]).unwrap();
        let gz = gz.finish().unwrap();
        assert_eq!(gunzip(&gz, 1000).unwrap().len(), 1000);
        assert!(gunzip(&gz, 999).unwrap_err().contains("too large"));
    }

    #[test]
    fn reads_stacks_root_first_with_inlined_frames_and_cpu_time() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("main.go");
        std::fs::write(&src, "").unwrap();
        let raw = profile(&src.to_string_lossy());
        assert!(looks_like_pprof(&raw));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &raw).unwrap();
        let gz = gz.finish().unwrap();
        assert!(looks_like_pprof(&gz));
        for data in [raw, gz] {
            let p = read(&data, "go test -cpuprofile").unwrap();
            assert_eq!((p.unit.as_str(), p.mode, p.total), ("ms", ProfileMode::Cpu, 4.0));
            let name = |n: &crate::ProfileNode| p.frames[n.frame as usize].name.as_str();
            let main = &p.nodes[p.nodes[0].children[0] as usize];
            assert_eq!((name(main), main.total, main.self_weight), ("main.main", 4.0, 1.0));
            let work = &p.nodes[main.children[0] as usize];
            let helper = &p.nodes[work.children[0] as usize];
            assert_eq!((name(work), name(helper), helper.self_weight), ("main.work", "main.helper", 3.0));
            let f = &p.frames[helper.frame as usize];
            assert_eq!((f.file.as_deref(), f.line), (Some(src.as_path()), Some(19)));
        }
        assert!(read(b"\x1f\x8b\x08\x00", "x").is_err());
        assert!(!looks_like_pprof(b"\x0a\xff"));
    }

    #[test]
    fn a_plain_profile_is_recognised_whatever_its_first_field() {
        // `time_nanos` (field 9) before the sample types: valid protobuf, which `decode` reads.
        let mut raw = ints(9, &[7]);
        raw.extend(profile("/nowhere/main.go"));
        assert_ne!(raw[0], 0x0a);
        assert!(looks_like_pprof(&raw));
        assert!(!looks_like_pprof(b"{\"nodes\":[]}"), "a V8 profile");
        assert!(!looks_like_pprof(b"\x48\x07"), "no sample types");
    }

    #[test]
    fn an_unsymbolized_location_is_a_frame_named_by_its_address() {
        // `main` calls native code at 0x4a: a location with an address and no lines.
        let mut p = bytes(1, &[ints(1, &[1]), ints(2, &[2])].concat());
        let mut sample = bytes(1, &[9, 1]);
        sample.extend(ints(2, &[5]));
        p.extend(bytes(2, &sample));
        let line = bytes(4, &[ints(1, &[1]), ints(2, &[3])].concat());
        p.extend(bytes(4, &[ints(1, &[1]), line].concat()));
        p.extend(bytes(4, &[ints(1, &[9]), ints(3, &[0x4a])].concat()));
        p.extend(bytes(5, &[ints(1, &[1]), ints(2, &[3])].concat()));
        for s in ["", "samples", "count", "main.main"] {
            p.extend(bytes(6, s.as_bytes()));
        }
        let profile = read(&p, "pprof").unwrap();
        let name = |n: &crate::ProfileNode| profile.frames[n.frame as usize].name.as_str();
        let main = &profile.nodes[profile.nodes[0].children[0] as usize];
        let native = &profile.nodes[main.children[0] as usize];
        assert_eq!((name(main), main.self_weight), ("main.main", 0.0));
        assert_eq!((name(native), native.self_weight), ("0x4a", 5.0));
    }
}
