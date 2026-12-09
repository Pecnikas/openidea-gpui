//! Where a Kotlin state machine suspends. The compiler stores the next `label` right before each
//! suspending call (`iconst_1; putfield label`), so the code index of that store, looked up in the
//! line table, is the line of suspension point `label`. The `label` field is the one the state
//! machine's `tableswitch` (or `lookupswitch`) reads.

use std::collections::BTreeMap;

const GETFIELD: u8 = 0xb4;
const PUTFIELD: u8 = 0xb5;
const TABLESWITCH: u8 = 0xaa;
const LOOKUPSWITCH: u8 = 0xab;
const WIDE: u8 = 0xc4;
const IINC: u8 = 0x84;

/// The length of the instruction at `at`, `None` for an unknown opcode or a truncated one.
fn length(code: &[u8], at: usize) -> Option<usize> {
    let op = *code.get(at)?;
    let n = match op {
        0x00..=0x0f | 0x1a..=0x35 | 0x3b..=0x83 | 0x85..=0x98 | 0xac..=0xb1 | 0xbe | 0xbf | 0xc2 | 0xc3 => 1,
        0x10 | 0x12 | 0x15..=0x19 | 0x36..=0x3a | 0xa9 | 0xbc => 2,
        0x11 | 0x13 | 0x14 | IINC | 0x99..=0xa8 | 0xb2..=0xb8 | 0xbb | 0xbd | 0xc0 | 0xc1 | 0xc6 | 0xc7 => 3,
        0xc5 => 4,
        0xb9 | 0xba | 0xc8 | 0xc9 => 5,
        WIDE => {
            if *code.get(at + 1)? == IINC {
                6
            } else {
                4
            }
        }
        TABLESWITCH | LOOKUPSWITCH => {
            let pad = (4 - (at + 1) % 4) % 4;
            let base = at + 1 + pad;
            let int = |i: usize| -> Option<i64> {
                let b = code.get(base + i * 4..base + i * 4 + 4)?;
                Some(i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])))
            };
            let tail = if op == TABLESWITCH {
                let (low, high) = (int(1)?, int(2)?);
                if high < low {
                    return None;
                }
                12 + usize::try_from((high - low + 1) * 4).ok()?
            } else {
                let pairs = int(1)?;
                8 + usize::try_from(pairs.checked_mul(8)?).ok()?
            };
            1 + pad + tail
        }
        _ => return None,
    };
    (at + n <= code.len()).then_some(n)
}

/// The constant an int push instruction pushes.
fn int_push(code: &[u8], at: usize) -> Option<i32> {
    match *code.get(at)? {
        op @ 0x02..=0x08 => Some(i32::from(op) - 3),
        0x10 => Some(i32::from(*code.get(at + 1)? as i8)),
        0x11 => Some(i32::from(i16::from_be_bytes([*code.get(at + 1)?, *code.get(at + 2)?]))),
        _ => None,
    }
}

fn index(code: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*code.get(at + 1)?, *code.get(at + 2)?]))
}

/// Suspension point `label` → code index of the store of `label` before its call. Empty when the
/// method is no state machine (or its code cannot be walked).
pub(super) fn label_stores(code: &[u8]) -> BTreeMap<u32, u64> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at < code.len() {
        let Some(n) = length(code, at) else { return BTreeMap::new() };
        starts.push(at);
        at += n;
    }
    let label = starts.windows(2).find_map(|w| {
        (code[w[0]] == GETFIELD && matches!(code[w[1]], TABLESWITCH | LOOKUPSWITCH)).then(|| index(code, w[0]))?
    });
    let Some(label) = label else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    for w in starts.windows(2) {
        if code[w[1]] == PUTFIELD
            && index(code, w[1]) == Some(label)
            && let Some(value) = int_push(code, w[0]).and_then(|v| u32::try_from(v).ok())
            && value > 0
        {
            out.entry(value).or_insert(w[0] as u64);
        }
    }
    out
}

/// The line of code index `at` in a JDWP line table (`(code index, line)`, any order).
pub(super) fn line_at(table: &[(u64, i32)], at: u64) -> Option<u32> {
    table
        .iter()
        .filter(|(index, _)| *index <= at)
        .max_by_key(|(index, _)| *index)
        .and_then(|(_, l)| u32::try_from(*l).ok())
}

/// The first line of a method: where a state machine that never suspended yet stands.
pub(super) fn first_line(table: &[(u64, i32)]) -> Option<u32> {
    table.iter().min_by_key(|(index, _)| *index).and_then(|(_, l)| u32::try_from(*l).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `fetchPrice` of `fixtures/kotlin-coroutines` as kotlinc 2.0.21 compiles it (`javap -c`), with
    /// the label field at constant pool index 15.
    fn fetch_price() -> Vec<u8> {
        let mut code = vec![
            0x2b, 0xc1, 0, 11, 0x99, 0, 32, 0x2b, 0xc0, 0, 11, 0x4e, 0x2d, 0xb4, 0, 15, 0x12, 16, 0x7e, 0x99, 0, 17,
            0x2d, 0x59, 0xb4, 0, 15, 0x12, 16, 0x64, 0xb5, 0, 15, 0xa7, 0, 12, 0xbb, 0, 11, 0x59, 0x2b, 0xb7, 0, 20,
            0x4e, 0x2d, 0xb4, 0, 24, 0x4d, 0xb8, 0, 30, 0x3a, 4, 0x2d, 0xb4, 0, 15,
        ];
        assert_eq!(code.len(), 59);
        // tableswitch at 59: pad 0 (60 % 4 == 0), default 135, 0..=1 → 80, 110.
        code.push(0xaa);
        for v in [135_i32 - 59, 0, 1, 80 - 59, 110 - 59] {
            code.extend(v.to_be_bytes());
        }
        assert_eq!(code.len(), 80);
        // 80: aload_2, invokestatic throwOnFailure, ldc2_w 60000, aload_3, aload_3, aload_0,
        // putfield L$0, aload_3, iconst_1, putfield label (95), invokestatic delay …
        code.extend([0x2c, 0xb8, 0, 36, 0x14, 0, 37, 0x2d, 0x2d, 0x2a, 0xb5, 0, 41, 0x2d, 0x04, 0xb5, 0, 15]);
        code.extend([0xb8, 0, 47, 0x59, 0x19, 4, 0xa6, 0, 19, 0x19, 4, 0xb0]);
        assert_eq!(code.len(), 110);
        code.extend([0x2d, 0xb4, 0, 41, 0xc0, 0, 49, 0x4b, 0x2c, 0xb8, 0, 36, 0x2c, 0x57, 0x2a, 0xb6, 0, 53]);
        code.extend([0x10, 10, 0x68, 0xb8, 0, 59, 0xb0, 0xbb, 0, 61, 0x59, 0x12, 63, 0xb7, 0, 66, 0xbf]);
        code
    }

    #[test]
    fn the_store_before_the_call_marks_the_suspension_point() {
        let stores = label_stores(&fetch_price());
        assert_eq!(stores.into_iter().collect::<Vec<_>>(), [(1, 94)]);
        let table = [(53, 15), (84, 16), (107, 15), (123, 17), (135, 15)];
        assert_eq!(line_at(&table, 94), Some(16), "the line of `delay(60_000)`");
        assert_eq!(first_line(&table), Some(15));
    }

    #[test]
    fn code_without_a_state_machine_has_no_points() {
        // iconst_1; putfield #5; return — no switch reads the field.
        assert!(label_stores(&[0x04, 0xb5, 0, 5, 0xb1]).is_empty());
        // An unknown opcode stops the walk instead of guessing.
        assert!(label_stores(&[0xff, 0xb4, 0, 5]).is_empty());
    }

    #[test]
    fn instruction_lengths_cover_switches_and_wide() {
        // lookupswitch at 1: pad 2, default, npairs 1, one pair → 1 + 2 + 8 + 8.
        let mut code = vec![0x00, LOOKUPSWITCH, 0, 0];
        code.extend(0i32.to_be_bytes());
        code.extend(1i32.to_be_bytes());
        code.extend([0, 0, 0, 1, 0, 0, 0, 9]);
        assert_eq!(length(&code, 1), Some(19));
        assert_eq!(length(&[WIDE, IINC, 0, 1, 0, 1], 0), Some(6));
        assert_eq!(length(&[WIDE, 0x15, 0, 1], 0), Some(4));
        assert_eq!(length(&[0x10], 0), None, "truncated");
        assert_eq!(int_push(&[0x02], 0), Some(-1));
        assert_eq!(int_push(&[0x11, 0x01, 0x00], 0), Some(256));
    }
}
