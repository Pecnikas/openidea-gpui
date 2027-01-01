//! What a name nobody defines was probably meant to be.

/// The names of `known` that are close enough to `name` to be a typing mistake, with how far they are.
fn near<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> impl Iterator<Item = (usize, &'n str)> {
    let written: Vec<char> = name.chars().collect();
    let limit = if written.len() < 4 { 1 } else { 2 };
    let distance = move |other: &str| {
        let other: Vec<char> = other.chars().collect();
        if other.len().abs_diff(written.len()) > limit {
            return usize::MAX;
        }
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
    known.map(move |k| (distance(k), k)).filter(move |(d, _)| (1..=limit).contains(d))
}

/// The name closest to `name`, when it is close enough to be a typing mistake.
pub fn closest<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    near(name, known).min().map(|(_, best)| best)
}

/// As [`closest`], unless several are as close.
pub fn only_closest<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    let all: Vec<(usize, &str)> = near(name, known).collect();
    let best = all.iter().min()?;
    all.iter().all(|other| other == best || other.0 > best.0).then_some(best.1)
}
