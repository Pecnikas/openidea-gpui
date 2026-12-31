//! What a name nobody defines was probably meant to be.

/// The name closest to `name`, when it is close enough to be a typing mistake.
pub fn closest<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    let written: Vec<char> = name.chars().collect();
    let distance = |other: &str| {
        let other: Vec<char> = other.chars().collect();
        let mut row: Vec<usize> = (0..=other.len()).collect();
        for (i, x) in written.iter().enumerate() {
            let mut corner = std::mem::replace(&mut row[0], i + 1);
            for (j, y) in other.iter().enumerate() {
                let next = (corner + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
                corner = std::mem::replace(&mut row[j + 1], next);
            }
        }
        row[other.len()]
    };
    let limit = if written.len() < 4 { 1 } else { 2 };
    let near = known.filter(|k| k.len().abs_diff(name.len()) <= 2).map(|k| (distance(k), k));
    near.filter(|(d, _)| (1..=limit).contains(d)).min().map(|(_, best)| best)
}
