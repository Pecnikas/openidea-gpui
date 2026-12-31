//! Stages and variables of a Dockerfile: what declares them, what uses them and what each instruction can see.

use super::expand::{self, Expanded, Use};
use super::parse::{Document, Heredoc, Instruction, Kind, Span, Word};
use super::spec;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Stage {
    /// In lower case, as the build compares it.
    pub name: Option<String>,
    /// In the source.
    pub name_at: Option<Span>,
    pub base: Base,
    /// The base as written.
    pub base_text: String,
    /// Its instructions, `FROM` first.
    pub instructions: std::ops::Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Stage(usize),
    Scratch,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Arg,
    Env,
}

/// `ARG NAME`, `ENV NAME=value`.
#[derive(Clone, Debug)]
pub struct Decl {
    pub name: String,
    pub kind: VarKind,
    /// The name, in the source.
    pub at: Span,
    pub value: Option<String>,
    pub instruction: usize,
    /// The place in the instruction's pairs.
    pub pair: usize,
    /// `None`: before the first `FROM`.
    pub stage: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// The build puts the value in.
    Build,
    /// The shell of `RUN` reads it.
    Shell,
    /// The container reads it when it runs: `CMD`, `ENTRYPOINT`, `HEALTHCHECK`.
    Container,
}

#[derive(Clone, Debug)]
pub struct VarUse {
    pub name: String,
    /// In the source.
    pub at: Span,
    pub reader: Reader,
    pub handles_missing: bool,
    pub instruction: usize,
    /// The place in the instruction's pairs, for `ARG` and `ENV`.
    pub pair: Option<usize>,
    /// Inside `ONBUILD`: the variables are those of another build.
    pub trigger: bool,
}

/// Where a stage is named: `FROM base`, `COPY --from=base`, `RUN --mount=from=base`.
#[derive(Clone, Debug)]
pub struct StageUse {
    pub text: String,
    /// In the source.
    pub at: Span,
    pub instruction: usize,
    pub stage: Option<usize>,
    pub kind: StageUseKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageUseKind {
    Base,
    CopyFrom,
    MountFrom,
}

/// An error in the variables of a piece of text.
#[derive(Clone, Debug)]
pub struct VarError {
    pub at: Span,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Model {
    pub stages: Vec<Stage>,
    pub decls: Vec<Decl>,
    pub uses: Vec<VarUse>,
    pub stage_uses: Vec<StageUse>,
    pub errors: Vec<VarError>,
    /// The declarations of each name, in file order.
    by_name: HashMap<String, Vec<usize>>,
    /// The stage of each instruction.
    stage_of: Vec<Option<usize>>,
}

/// What one place of the file sees.
#[derive(Clone, Copy)]
struct Sight {
    instruction: usize,
    /// Within an `ARG`, which sees its earlier names.
    pair: Option<usize>,
    /// `None`: only what is before the first `FROM`.
    stage: Option<usize>,
}

impl Sight {
    fn new(model: &Model, doc: &Document, instruction: usize, pair: Option<usize>) -> Self {
        let is = |kind| doc.instructions.get(instruction).is_some_and(|i| i.is(kind));
        let stage = model.stage_at(instruction).filter(|_| !is(Kind::From));
        Self { instruction, pair: pair.filter(|_| is(Kind::Arg)), stage }
    }

    fn sees(&self, d: &Decl) -> bool {
        d.instruction < self.instruction || (d.instruction == self.instruction && self.pair.is_some_and(|p| d.pair < p))
    }
}

impl Model {
    pub fn of(doc: &Document) -> Self {
        let mut model = Self::default();
        for (i, ins) in doc.instructions.iter().enumerate() {
            if ins.is(Kind::From) {
                if let Some(last) = model.stages.last_mut() {
                    last.instructions.end = i;
                }
                let stage = model.stage(doc, i);
                model.stages.push(stage);
            }
            let stage = model.stages.len().checked_sub(1);
            model.stage_of.push(stage);
            model.declare(ins, i, stage);
        }
        if let Some(last) = model.stages.last_mut() {
            last.instructions.end = doc.instructions.len();
        }
        for (i, ins) in doc.instructions.iter().enumerate() {
            model.read(doc, ins, i, false);
        }
        model
    }

    fn stage(&self, doc: &Document, i: usize) -> Stage {
        let ins = &doc.instructions[i];
        let word = ins.words.first();
        let base_text = word.map(|w| w.text.clone()).unwrap_or_default();
        let resolved = expand::expand(&base_text, doc.escape, &|name| self.global_value(doc, name, i, 0));
        let base = match resolved {
            Ok(Expanded { text, .. }) if text == "scratch" => Base::Scratch,
            Ok(Expanded { text, exact: true, .. }) => self.find_stage(&text, None).map_or(Base::Image, Base::Stage),
            _ => Base::Image,
        };
        let name = ins.words.get(2).filter(|_| ins.words[1].text.eq_ignore_ascii_case("as"));
        Stage {
            name: name.map(|w| w.text.to_lowercase()),
            name_at: name.map(|w| ins.at(&w.at)),
            base,
            base_text,
            instructions: i..i + 1,
        }
    }

    fn declare(&mut self, ins: &Instruction, i: usize, stage: Option<usize>) {
        let kind = match ins.kind {
            Some(Kind::Arg) => VarKind::Arg,
            Some(Kind::Env) => VarKind::Env,
            _ => return,
        };
        for (pair, p) in ins.pairs.iter().enumerate().filter(|(_, p)| !p.key.text.is_empty()) {
            self.by_name.entry(p.key.text.clone()).or_default().push(self.decls.len());
            self.decls.push(Decl {
                name: p.key.text.clone(),
                kind,
                at: ins.at(&p.key.at),
                value: p.value.as_ref().map(|v| v.text.clone()),
                instruction: i,
                pair,
                stage,
            });
        }
    }

    /// The declarations of `name`, in file order.
    pub fn named(&self, name: &str) -> &[usize] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn stage_at(&self, instruction: usize) -> Option<usize> {
        self.stage_of.get(instruction).copied().flatten()
    }

    /// The last stage called `name` (the one the build takes), among the first `before`.
    pub fn find_stage(&self, name: &str, before: Option<usize>) -> Option<usize> {
        let name = name.to_lowercase();
        self.stages[..before.unwrap_or(self.stages.len())].iter().rposition(|s| s.name.as_ref() == Some(&name))
    }

    /// `stage` and the stages it is based on.
    pub fn chain(&self, stage: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(stage), |s| match self.stages[*s].base {
            Base::Stage(base) => Some(base),
            _ => None,
        })
    }

    /// The last base of `stage`: an image, or nothing at all.
    pub fn root(&self, stage: usize) -> Base {
        self.chain(stage).last().map_or(Base::Image, |s| self.stages[s].base)
    }

    /// The declarations an instruction sees, nearest first. `FROM` and what is before it see the `ARG`s before the first
    /// `FROM`; `pair` is the place among the names of an `ARG`, where each sees the ones before it.
    pub fn visible(
        &self,
        doc: &Document,
        instruction: usize,
        pair: Option<usize>,
    ) -> impl Iterator<Item = (usize, &Decl)> {
        let sight = Sight::new(self, doc, instruction, pair);
        let scopes: Vec<Option<usize>> = self.scopes(sight.stage).collect();
        scopes.into_iter().flat_map(move |scope| {
            self.decls.iter().enumerate().rev().filter(move |(_, d)| d.stage == scope && sight.sees(d))
        })
    }

    /// Where the declarations a stage sees can be, nearest first.
    fn scopes(&self, stage: Option<usize>) -> impl Iterator<Item = Option<usize>> {
        let global = stage.is_none().then_some(None);
        stage.into_iter().flat_map(|s| self.chain(s)).map(Some).chain(global)
    }

    pub fn find(&self, doc: &Document, name: &str, instruction: usize, pair: Option<usize>) -> Option<usize> {
        let named = self.named(name);
        if named.is_empty() {
            return None;
        }
        let sight = Sight::new(self, doc, instruction, pair);
        self.scopes(sight.stage).find_map(|scope| {
            // In file order: the ones of one stage are together.
            let end = named.partition_point(|d| self.decls[*d].stage <= scope);
            let mut own = named[..end].iter().rev().take_while(|d| self.decls[**d].stage == scope);
            own.find(|d| sight.sees(&self.decls[**d])).copied()
        })
    }

    /// The `ARG` before the first `FROM` that gives a stage's `ARG name` its value.
    pub fn global(&self, name: &str) -> Option<usize> {
        self.named(name).iter().rfind(|d| self.decls[**d].stage.is_none()).copied()
    }

    fn global_value(&self, doc: &Document, name: &str, before: usize, depth: usize) -> Option<String> {
        let early = |d: &&usize| self.decls[**d].stage.is_none() && self.decls[**d].instruction < before;
        let decl = *self.named(name).iter().rfind(early)?;
        self.value(doc, decl, depth + 1)
    }

    /// The value of a declaration when nothing is passed with `--build-arg`, where it can be told.
    pub fn value(&self, doc: &Document, decl: usize, depth: usize) -> Option<String> {
        let d = self.decls.get(decl).filter(|_| depth < 16)?;
        let Some(value) = &d.value else {
            let global = self.global(&d.name).filter(|_| d.stage.is_some())?;
            return self.value(doc, global, depth + 1);
        };
        let lookup = |name: &str| {
            let from = self.find(doc, name, d.instruction, Some(d.pair))?;
            self.value(doc, from, depth + 1)
        };
        expand::expand(value, doc.escape, &lookup).ok().filter(|e| e.exact).map(|e| e.text)
    }

    /// `text` as an instruction sees it, where every value can be told; `true` when only `ENV` values went into it.
    pub fn resolve(&self, doc: &Document, text: &str, instruction: usize) -> Option<(String, bool)> {
        let fixed = std::cell::Cell::new(true);
        let lookup = |name: &str| {
            let decl = self.find(doc, name, instruction, None)?;
            fixed.set(fixed.get() && self.decls[decl].kind == VarKind::Env);
            self.value(doc, decl, 0)
        };
        let expanded = expand::expand(text, doc.escape, &lookup).ok().filter(|e| e.exact)?;
        Some((expanded.text, fixed.get()))
    }

    fn read(&mut self, doc: &Document, ins: &Instruction, i: usize, trigger: bool) {
        let Some(kind) = ins.kind else { return };
        if let Some(inner) = &ins.trigger {
            return self.read(doc, inner, i, true);
        }
        let base = VarUse {
            name: String::new(),
            at: 0..0,
            reader: Reader::Build,
            handles_missing: false,
            instruction: i,
            pair: None,
            trigger,
        };
        let uses = |found: Vec<Use>, base: &VarUse, place: &dyn Fn(&Span) -> Span| -> Vec<VarUse> {
            let make =
                |u: Use| VarUse { name: u.name, at: place(&u.at), handles_missing: u.handles_missing, ..base.clone() };
            found.into_iter().map(make).collect()
        };
        let mut build: Vec<(Span, Option<usize>)> = Vec::new();
        for flag in &ins.flags {
            let expanded = match kind {
                Kind::Copy | Kind::Add => flag.name != "from",
                Kind::From | Kind::Run => true,
                _ => false,
            };
            build.extend(flag.value_at.clone().filter(|_| expanded).map(|at| (at, None)));
        }
        match kind {
            Kind::From => build.extend(ins.words.first().map(|w| (w.at.clone(), None))),
            Kind::Copy | Kind::Add => {
                let heredoc = |w: &Word| ins.heredocs.iter().any(|h| h.at == w.at);
                build.extend(ins.words.iter().filter(|w| !heredoc(w)).map(|w| (w.at.clone(), None)));
            }
            Kind::Expose | Kind::User | Kind::Volume | Kind::Workdir | Kind::Stopsignal => {
                build.extend(ins.words.iter().map(|w| (w.at.clone(), None)));
            }
            Kind::Arg | Kind::Env | Kind::Label => {
                for (n, pair) in ins.pairs.iter().enumerate() {
                    if kind != Kind::Arg {
                        build.push((pair.key.at.clone(), Some(n)));
                    }
                    build.extend(pair.value.as_ref().map(|v| (v.at.clone(), Some(n))));
                }
            }
            Kind::Run | Kind::Cmd | Kind::Entrypoint | Kind::Healthcheck => {
                let reader = if kind == Kind::Run { Reader::Shell } else { Reader::Container };
                let base = VarUse { reader, ..base.clone() };
                for word in &ins.words {
                    let place = |s: &Span| ins.at(&(word.at.start + s.start..word.at.start + s.end));
                    self.uses.extend(uses(expand::script_uses(ins.word(&word.at)), &base, &place));
                }
            }
            Kind::Shell | Kind::Maintainer | Kind::Onbuild => {}
        }
        for (at, pair) in build {
            let base = VarUse { pair, ..base.clone() };
            let place = |s: &Span| ins.at(&(at.start + s.start..at.start + s.end));
            match expand::expand(ins.word(&at), doc.escape, &|_| None) {
                Ok(found) => self.uses.extend(uses(found.uses, &base, &place)),
                Err(e) => self.errors.push(VarError { at: place(&e.at), message: e.message }),
            }
        }
        for Heredoc { body, expand, .. } in &ins.heredocs {
            let text = doc_text(doc, body);
            let reader = if kind == Kind::Run { Reader::Shell } else { Reader::Build };
            if kind == Kind::Run || *expand {
                let place = |s: &Span| body.start + s.start..body.start + s.end;
                self.uses.extend(uses(expand::script_uses(text), &VarUse { reader, ..base.clone() }, &place));
            }
        }
        if !trigger {
            self.read_stages(doc, ins, i);
        }
    }

    fn read_stages(&mut self, _doc: &Document, ins: &Instruction, i: usize) {
        let mut push = |text: &str, at: Span, kind, stage| {
            self.stage_uses.push(StageUse { text: text.to_owned(), at: ins.at(&at), instruction: i, stage, kind });
        };
        match ins.kind {
            Some(Kind::From) => {
                let stage = self.stage_of[i].map(|s| self.stages[s].base);
                if let (Some(word), Some(Base::Stage(base))) = (ins.words.first(), stage) {
                    push(&word.text, word.at.clone(), StageUseKind::Base, Some(base));
                }
            }
            Some(Kind::Copy) => {
                let from = ins.flag("from");
                if let Some((text, at)) = from.and_then(|f| f.value.as_deref().zip(f.value_at.clone())) {
                    let stage = stage_named(&self.stages, text);
                    push(text, at, StageUseKind::CopyFrom, stage);
                }
            }
            Some(Kind::Run) => {
                for (text, at) in ins.flags.iter().filter(|f| f.name == "mount").flat_map(|f| mount_fields(ins, f)) {
                    if let Some(name) = text.strip_prefix("from=") {
                        let stage = stage_named(&self.stages, name);
                        push(name, at.start + 5..at.end, StageUseKind::MountFrom, stage);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The stage `--from` means: by name, or by number.
fn stage_named(stages: &[Stage], text: &str) -> Option<usize> {
    if let Ok(index) = text.parse::<usize>() {
        return (index < stages.len()).then_some(index);
    }
    let name = text.to_lowercase();
    stages.iter().rposition(|s| s.name.as_ref() == Some(&name))
}

/// The comma-separated fields of `--mount`, with their places in the instruction's text.
pub fn mount_fields<'a>(ins: &'a Instruction, flag: &super::parse::Flag) -> Vec<(&'a str, Span)> {
    let Some(at) = flag.value_at.clone() else { return Vec::new() };
    let text = ins.word(&at);
    let lead = text.len() - text.trim_start_matches(['"', '\'']).len();
    let mut start = at.start + lead;
    let mut fields = Vec::new();
    for field in text.trim_matches(['"', '\'']).split(',') {
        fields.push((field, start..start + field.len()));
        start += field.len() + 1;
    }
    fields
}

fn doc_text<'a>(doc: &'a Document, at: &Span) -> &'a str {
    doc.source.get(at.clone()).unwrap_or_default()
}

/// A variable the build itself provides to an instruction.
pub fn is_predefined(name: &str, global: bool) -> bool {
    spec::is_proxy_arg(name) || name == "PATH" || (global && spec::platform_arg(name).is_some())
}
