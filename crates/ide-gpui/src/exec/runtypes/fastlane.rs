//! The form of a fastlane lane: the lane, its options, and whether Bundler runs it.

use super::{Line, Type, check, dir, f, p, params, req, words};
use crate::exec::run::join_args;

const BUNDLE: [&str; 2] = ["exec", "fastlane"];

pub(super) static FASTLANE: Type = Type {
    id: "fastlane",
    label: "fastlane",
    owns_cwd: true,
    defaults: &[],
    fields: &[
        req("lane", "Lane"),
        f("options", "Options (name:value)"),
        check("bundler", "Run with bundle exec"),
        f("fastlaneDir", "Directory"),
    ],
    line: |q| {
        let bundler = p(q, "bundler") == "true";
        let lead: &[&str] = if bundler { &BUNDLE } else { &[] };
        let lead: Vec<String> = lead.iter().map(|w| (*w).to_owned()).collect();
        let dir = p(q, "fastlaneDir").trim();
        Line {
            command: if bundler { "bundle" } else { "fastlane" }.into(),
            args: [lead, words(q, "lane"), words(q, "options")].concat(),
            cwd: (!dir.is_empty()).then(|| dir.to_owned()),
        }
    },
    from: |c| {
        let (bundler, rest) = match c.command.as_str() {
            "fastlane" => (false, c.args.as_slice()),
            "bundle" => (true, c.args.strip_prefix(BUNDLE.map(str::to_owned).as_slice())?),
            _ => return None,
        };
        // `ios beta build:7`: the options start at the first word with a colon.
        let split = rest.iter().position(|a| a.contains(':')).unwrap_or(rest.len());
        let (lane, options) = rest.split_at(split);
        if lane.is_empty() {
            return None;
        }
        Some(params(&[
            ("lane", join_args(lane)),
            ("options", join_args(options)),
            ("bundler", if bundler { "true" } else { "" }.to_owned()),
            ("fastlaneDir", dir(c)),
        ]))
    },
};
