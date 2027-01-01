use crate::worktree::turn::{SincePrevious, TurnStart};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::borrow::Cow;

/// Shorter lists are written whole.
pub(super) const LONG: usize = 200;

pub(crate) fn serialize<S: Serializer>(turns: &[Option<TurnStart>], to: S) -> Result<S::Ok, S::Error> {
    let mut previous: Option<&TurnStart> = None;
    let packed = turns.iter().map(|turn| {
        let turn = turn.as_ref()?;
        let from = previous.replace(turn);
        Some(from.and_then(|from| difference(from, turn)).map_or(Cow::Borrowed(turn), Cow::Owned))
    });
    packed.collect::<Vec<_>>().serialize(to)
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Option<TurnStart>>, D::Error> {
    let mut turns = Vec::<Option<TurnStart>>::deserialize(from)?;
    let mut previous: Option<usize> = None;
    for i in 0..turns.len() {
        let (earlier, rest) = turns.split_at_mut(i);
        let Some(turn) = &mut rest[0] else { continue };
        if let Some(gone) = turn.since_previous.take() {
            let base = previous
                .and_then(|p| earlier[p].as_ref())
                .ok_or_else(|| D::Error::custom("a turn is saved without the one it follows"))?;
            let mut before = base.before.clone();
            before.retain(|rel, _| !gone.before.contains(rel));
            before.append(&mut turn.before);
            turn.before = before;
            turn.saved.extend(base.saved.difference(&gone.saved).cloned());
        }
        previous = Some(i);
    }
    Ok(turns)
}

fn difference(from: &TurnStart, turn: &TurnStart) -> Option<TurnStart> {
    if turn.before.len() < LONG {
        return None;
    }
    let new = || turn.before.iter().filter(|(rel, stamp)| from.before.get(*rel) != Some(*stamp));
    let gone = || from.before.keys().filter(|rel| !turn.before.contains_key(*rel));
    if new().count() + gone().count() > turn.before.len() / 2 {
        return None;
    }
    Some(TurnStart {
        unknown: turn.unknown.clone(),
        head: turn.head.clone(),
        heads: turn.heads.clone(),
        before: new().map(|(rel, stamp)| (rel.clone(), *stamp)).collect(),
        saved: turn.saved.difference(&from.saved).cloned().collect(),
        links: turn.links.clone(),
        changed: turn.changed.clone(),
        stamped: turn.stamped,
        since_previous: Some(SincePrevious {
            before: gone().cloned().collect(),
            saved: from.saved.difference(&turn.saved).cloned().collect(),
        }),
    })
}
