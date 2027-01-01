//! Signatures of commits, checked as the log shows them.

use crate::model::history::LogDetails;
use gix::ObjectId;

use ide_core::{CancellationToken, IdeResult};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) struct LogSignature {
    pub code: String,
    pub signer: String,
    pub key: String,
    pub fingerprint: String,
}

impl LogSignature {
    pub(crate) fn apply(&self, details: &mut LogDetails) {
        details.signature.clone_from(&self.code);
        details.signer.clone_from(&self.signer);
        details.key.clone_from(&self.key);
        details.fingerprint.clone_from(&self.fingerprint);
    }
}

pub(super) const SIGNATURE_TTL: Duration = Duration::from_secs(60);

const MAX_SIGNATURES: usize = 1_000;

#[derive(Default)]
pub(crate) struct LogSignatureCache {
    pub generation: u64,
    entries: HashMap<ObjectId, (Instant, LogSignature)>,
}

impl LogSignatureCache {
    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
    }

    pub(crate) fn get(&self, id: &ObjectId, now: Instant) -> Option<&LogSignature> {
        self.entries
            .get(id)
            .filter(|(checked_at, _)| now.saturating_duration_since(*checked_at) < SIGNATURE_TTL)
            .map(|(_, signature)| signature)
    }

    pub(crate) fn store(&mut self, generation: u64, checked_at: Instant, signatures: HashMap<ObjectId, LogSignature>) {
        if generation != self.generation || signatures.is_empty() {
            return;
        }
        self.entries.retain(|_, (time, _)| checked_at.saturating_duration_since(*time) < SIGNATURE_TTL);
        for (id, signature) in signatures {
            if self.entries.get(&id).is_none_or(|(time, _)| *time <= checked_at) {
                self.entries.insert(id, (checked_at, signature));
            }
        }
        let excess = self.entries.len().saturating_sub(MAX_SIGNATURES);
        if excess > 0 {
            let mut ages: Vec<_> = self.entries.iter().map(|(id, (time, _))| (*time, *id)).collect();
            ages.sort_unstable();
            for (_, id) in ages.into_iter().take(excess) {
                self.entries.remove(&id);
            }
        }
    }
}

pub(crate) fn log_signatures(
    root: &Path,
    commits: &HashSet<ObjectId>,
    cancel: &CancellationToken,
) -> IdeResult<HashMap<ObjectId, LogSignature>> {
    if commits.is_empty() {
        return Ok(HashMap::new());
    }
    let mut stdin = String::new();
    for id in commits {
        use std::fmt::Write;
        let _ = writeln!(stdin, "{id}");
    }
    let output = crate::cli::run_cancellable_stdin(
        root,
        &[
            "log",
            "--no-walk=unsorted",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "-z",
            "--format=%H%x00%G?%x00%GS%x00%GK%x00%GF",
            "--stdin",
            "--",
        ],
        stdin.as_bytes(),
        cancel,
    )?;
    let text = output.stdout_str();
    let fields: Vec<_> = text.split_terminator('\0').collect();
    Ok(fields
        .as_chunks::<5>()
        .0
        .iter()
        .filter_map(|row| {
            let id = ObjectId::from_hex(row[0].as_bytes()).ok()?;
            let code = match row[1] {
                "G" | "U" | "B" | "E" | "X" | "Y" | "R" => row[1],
                // The caller only requests commits with a signature header.
                _ => "E",
            };
            Some((
                id,
                LogSignature {
                    code: code.into(),
                    signer: row[2].into(),
                    key: row[3].into(),
                    fingerprint: row[4].into(),
                },
            ))
        })
        .collect())
}
