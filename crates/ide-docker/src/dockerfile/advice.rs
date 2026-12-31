//! Advice on Dockerfiles that build as they are: a short list in the spirit of hadolint, apart from the problems so it
//! can be turned off as a whole. Everything here is [`Severity::Weak`].

use super::check::{Fix, Problem, Severity};
use super::context::is_remote;
use super::model::{Base, Model};
use super::parse::{Document, Form, Instruction, Kind, Span};

/// Words of a variable's name that say it holds a secret, and words that say it does not. BuildKit's lists.
const SECRETS: [&str; 11] =
    ["apikey", "auth", "credential", "credentials", "key", "password", "pword", "passwd", "psw", "secret", "token"];
const NOT_SECRETS: [&str; 3] = ["public", "file", "version"];

/// What `ADD` unpacks.
const ARCHIVES: [&str; 9] = [".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst"];

/// A command of a shell script: its words, in the source.
struct Command<'a> {
    words: Vec<(&'a str, Span)>,
}

impl Command<'_> {
    fn is(&self, name: &str) -> bool {
        self.words.first().is_some_and(|(w, _)| *w == name)
    }

    /// The place of `apt-get <action>`.
    fn apt(&self, actions: &[&str]) -> Option<&Span> {
        if !self.is("apt-get") && !self.is("apt") {
            return None;
        }
        let action = self.words[1..].iter().find(|(w, _)| !w.starts_with('-') && !w.contains('='))?;
        actions.contains(&action.0).then_some(&action.1)
    }
}

pub fn advise(doc: &Document, model: &Model) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut add = |at: Span, code: &'static str, message: String, fix: Option<Fix>| {
        found.push(Problem { at, severity: Severity::Weak, code, message, fix, cause: None });
    };
    // The stages whose layers end up in the image.
    let kept: Vec<usize> = model.stages.len().checked_sub(1).map(|s| model.chain(s).collect()).unwrap_or_default();
    for (i, ins) in doc.instructions.iter().enumerate() {
        let Some(kind) = ins.kind else { continue };
        let stage = model.stage_at(i);
        match kind {
            Kind::From => {
                let Some(word) =
                    ins.words.first().filter(|_| stage.is_some_and(|s| model.stages[s].base == Base::Image))
                else {
                    continue;
                };
                let Some((image, _)) = model.resolve(doc, &word.text, i) else { continue };
                let tag = image.rsplit('/').next().and_then(|n| n.split_once(':')).map(|(_, t)| t);
                if !image.is_empty() && !image.contains('@') && matches!(tag, None | Some("latest")) {
                    let message =
                        "Without a version tag the build can take another image tomorrow: name one, such as `:1.2`";
                    add(ins.at(&word.at), "unpinned-image", message.into(), None);
                }
            }
            Kind::Add => {
                let sources = &ins.words[..ins.words.len().saturating_sub(1)];
                let plain = |s: &str| {
                    let s = s.to_lowercase();
                    !is_remote(&s) && !s.contains(['$', '*', '?', '[']) && !ARCHIVES.iter().any(|a| s.ends_with(a))
                };
                let own = ins.flags.iter().any(|f| matches!(f.name.as_str(), "checksum" | "keep-git-dir" | "unpack"));
                if !own && !sources.is_empty() && sources.iter().all(|s| plain(&s.text)) {
                    let at = ins.at(&ins.name);
                    let fix = Fix { title: "Change to `COPY`".into(), at: at.clone(), text: "COPY".into() };
                    let message = "`COPY` is enough here: `ADD` is for downloads and for unpacking archives";
                    add(at, "add-for-copy", message.into(), Some(fix));
                }
            }
            Kind::Arg | Kind::Env if stage.is_some() => {
                for pair in ins.pairs.iter().filter(|p| names_secret(&p.key.text)) {
                    let message = format!(
                        "`{}` stays readable in the image. Give secrets with `RUN --mount=type=secret,id=…`",
                        pair.key.text
                    );
                    add(ins.at(&pair.key.at), "secret-in-image", message, None);
                }
            }
            Kind::Cmd | Kind::Entrypoint if ins.form == Form::Plain && !ins.words.is_empty() => {
                // With a `SHELL` of its own the image means the shell form.
                let shell = |s: usize| {
                    let range = model.stages[s].instructions.clone();
                    range.filter(|n| *n < i).any(|n| doc.instructions[n].is(Kind::Shell))
                };
                if stage.is_some_and(|s| !model.chain(s).any(shell)) {
                    let message = "Runs under a shell, which does not pass on the stop signal. Write a JSON array: `[\"program\", \"argument\"]`";
                    add(ins.at(&ins.name), "shell-form", message.into(), None);
                }
            }
            Kind::Run if ins.form == Form::Plain => {
                for (at, code, message, fix) in run(doc, ins, stage.is_some_and(|s| kept.contains(&s))) {
                    add(at, code, message, fix);
                }
            }
            _ => {}
        }
    }
    if let Some((at, message)) = root_user(doc, model) {
        add(at, "root-user", message, None);
    }
    found.sort_by_key(|p| p.at.start);
    found
}

fn names_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    let has = |words: &[&str]| name.split('_').any(|part| words.contains(&part));
    has(&SECRETS) && !has(&NOT_SECRETS)
}

type Advice = (Span, &'static str, String, Option<Fix>);

fn run(doc: &Document, ins: &Instruction, kept: bool) -> Vec<Advice> {
    let mut found: Vec<Advice> = Vec::new();
    let rest = ins.word(&ins.rest);
    let mut scripts = vec![commands(rest, &|s| ins.at(&(ins.rest.start + s.start..ins.rest.start + s.end)))];
    let mut texts = vec![rest];
    // `RUN <<EOF` is a script; with a command before it the heredoc is that command's input.
    if rest.starts_with("<<") {
        for heredoc in &ins.heredocs {
            let body = &doc.source[heredoc.body.clone()];
            if !body.starts_with("#!") {
                scripts.push(commands(body, &|s| heredoc.body.start + s.start..heredoc.body.start + s.end));
                texts.push(body);
            }
        }
    }
    let says = |what: &str| texts.iter().any(|t| t.contains(what));
    let all = || scripts.iter().flatten();
    if let Some(cd) = scripts.iter().flat_map(|s| s.first()).find(|c| {
        // Work in a temporary folder ends with the command.
        c.is("cd") && c.words.len() == 2 && !c.words[1].0.starts_with("/tmp") && !c.words[1].0.starts_with('$')
    }) {
        let message = if all().count() == 1 {
            "`cd` alone does nothing: the next instruction starts in the old folder. Use `WORKDIR`"
        } else {
            "`WORKDIR` sets the folder for this and the next instructions"
        };
        found.push((cd.words[0].1.start..cd.words[1].1.end, "cd-for-workdir", message.into(), None));
    }
    for command in all().filter(|c| c.is("sudo")) {
        let at = command.words[0].1.clone();
        let fix = command.words.get(1).map(|(_, next)| Fix {
            title: "Remove `sudo`".into(),
            at: at.start..next.start,
            text: String::new(),
        });
        let message = "`sudo` is not needed: `RUN` works as root unless `USER` says otherwise";
        found.push((
            at,
            "sudo",
            message.into(),
            fix.filter(|_| command.words.get(1).is_some_and(|(w, _)| !w.starts_with('-'))),
        ));
    }
    let update = all().find_map(|c| c.apt(&["update"]));
    let installs: Vec<_> = all().filter_map(|c| Some((c, c.apt(&["install"])?))).collect();
    let yes = |w: &str| matches!(w, "--yes" | "--assume-yes" | "-qq") || (is_short(w) && w.contains('y'));
    for (command, at) in &installs {
        if !command.words.iter().any(|(w, _)| yes(w)) && !says("Assume-Yes") && !says("yes |") {
            let fix = Fix { title: "Add `-y`".into(), at: at.end..at.end, text: " -y".into() };
            let message = "Without `-y` it waits for an answer, and the build stops";
            found.push(((*at).clone(), "apt-yes", message.into(), Some(fix)));
        }
    }
    if let Some(at) = update {
        let more = ["install", "upgrade", "dist-upgrade", "full-upgrade", "build-dep", "satisfy", "download", "source"];
        let mounted = ins.flags.iter().any(|f| f.value.as_deref().is_some_and(|v| v.contains("/var/lib/apt")));
        if all().all(|c| c.apt(&more).is_none()) {
            let message = "On its own this layer is reused with an old package list. Join it with the install: `apt-get update && apt-get install -y …`";
            found.push((at.clone(), "apt-update-alone", message.into(), None));
        } else if kept && !installs.is_empty() && !mounted && !says("/var/lib/apt") && !says("dist-clean") {
            let message = "The package lists stay in the image. End the command with `rm -rf /var/lib/apt/lists/*`";
            found.push((at.clone(), "apt-lists", message.into(), None));
        }
    }
    found
}

/// `-qy`, not `--yes`.
fn is_short(word: &str) -> bool {
    word.starts_with('-') && !word.starts_with("--") && word[1..].bytes().all(|c| c.is_ascii_alphabetic())
}

/// The commands of a script. Quoted text stays one word; `VAR=x` and the shell's keywords before a command are left out.
fn commands<'a>(text: &'a str, place: &dyn Fn(Span) -> Span) -> Vec<Command<'a>> {
    let mut found: Vec<Command> = Vec::new();
    let mut words: Vec<(&str, Span)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut quote = None;
    let mut skip = false;
    let mut comment = false;
    for (i, c) in text.char_indices().chain([(text.len(), '\n')]) {
        if std::mem::take(&mut skip) && i < text.len() {
            continue;
        }
        if comment {
            comment = c != '\n';
            continue;
        }
        if let Some(q) = quote.filter(|_| i < text.len()) {
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                skip = true;
            }
            continue;
        }
        let ends = matches!(c, '&' | '|' | ';' | '\n' | '(' | ')' | '`');
        if !ends && !c.is_whitespace() {
            if c == '#' && start.is_none() {
                comment = true;
                continue;
            }
            start.get_or_insert(i);
            match c {
                '"' | '\'' => quote = Some(c),
                '\\' => skip = true,
                _ => {}
            }
            continue;
        }
        if let Some(from) = start.take() {
            let word = &text[from..i];
            let keyword =
                matches!(word, "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "time");
            let assigns = word
                .split_once('=')
                .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'));
            if !words.is_empty() || !(keyword || assigns) {
                words.push((word, place(from..i)));
            }
        }
        if ends && !words.is_empty() {
            found.push(Command { words: std::mem::take(&mut words) });
        }
    }
    found
}

/// The image that runs a command as root, as far as the file tells.
fn root_user(doc: &Document, model: &Model) -> Option<(Span, String)> {
    let last = model.stages.len().checked_sub(1)?;
    let chain: Vec<usize> = model.chain(last).collect();
    let own = |kinds: &[Kind]| {
        let kinds = kinds.to_vec();
        chain.iter().find_map(|s| {
            let range = model.stages[*s].instructions.clone();
            range.rev().find(|i| doc.instructions[*i].kind.is_some_and(|k| kinds.contains(&k)))
        })
    };
    // Without a command it is an image to build on, or files to export.
    own(&[Kind::Cmd, Kind::Entrypoint])?;
    if let Some(i) = own(&[Kind::User]) {
        let ins = &doc.instructions[i];
        let word = ins.words.first()?;
        let (user, _) = model.resolve(doc, &word.text, i)?;
        let root = matches!(user.split(':').next(), Some("root" | "0"));
        return root.then(|| (ins.at(&word.at), "The container runs as root: end with a `USER` that is not".into()));
    }
    let base = *chain.last()?;
    let from = &doc.instructions[model.stages[last].instructions.start];
    let image = model.stages[base].base_text.to_lowercase();
    if model.root(last) != Base::Image || ["nonroot", "rootless", "unprivileged"].iter().any(|n| image.contains(n)) {
        return None;
    }
    let message = "The container runs as root, unless the base image sets a user. Add `USER` before the command";
    Some((from.at(&from.name), message.into()))
}

#[cfg(test)]
mod tests {
    use crate::dockerfile::Dockerfile;

    fn advice(text: &str) -> Vec<&'static str> {
        Dockerfile::new(text).advice().into_iter().map(|p| p.code).collect()
    }

    /// The advice on one instruction of a file that has no other.
    fn on(line: &str) -> Vec<&'static str> {
        advice(&format!("FROM alpine:3.20\n{line}\n"))
    }

    /// The instruction with its first fix applied.
    fn fixed(line: &str) -> String {
        let text = format!("FROM alpine:3.20\n{line}");
        let fix = Dockerfile::new(&text).advice().remove(0).fix.expect("a fix");
        let mut out = text;
        out.replace_range(fix.at, &fix.text);
        out.split_once('\n').unwrap().1.to_owned()
    }

    #[test]
    fn images_have_a_version() {
        assert_eq!(advice("FROM alpine"), ["unpinned-image"]);
        assert_eq!(advice("FROM localhost:5000/app:latest"), ["unpinned-image"]);
        assert_eq!(advice("ARG V=latest\nFROM node:$V"), ["unpinned-image"]);
        let fine = "ARG IMAGE\nARG V=3\nFROM a:$V AS b\nFROM b\nFROM $IMAGE\nFROM scratch\nFROM x@sha256:1\n";
        assert_eq!(advice(fine), Vec::<&str>::new());
    }

    #[test]
    fn apt() {
        assert_eq!(on("RUN apt-get update"), ["apt-update-alone"]);
        assert_eq!(on("RUN apt-get update && apt-get install curl"), ["apt-lists", "apt-yes"]);
        assert_eq!(fixed("RUN apt-get install curl"), "RUN apt-get install -y curl");
        for fine in [
            "RUN apt-get update && apt-get install -y curl && rm -rf /var/lib/apt/lists/*",
            "RUN apt-get update \\\n  # tools\n  && DEBIAN_FRONTEND=noninteractive apt-get -qy install \\\n  curl; apt-get dist-clean",
            "RUN --mount=type=cache,target=/var/lib/apt apt-get update && apt-get install -yq curl",
            "RUN echo \"apt-get install curl\"",
            "RUN <<EOF\napt-get update\n# apt-get install x\napt-get install -y curl\nrm -rf /var/lib/apt/lists/*\nEOF",
        ] {
            assert_eq!(on(fine), Vec::<&str>::new(), "{fine}");
        }
        assert_eq!(on("RUN <<EOF\napt-get install curl\nEOF"), ["apt-yes"]);
        // The layers of a stage that is only copied from do not matter.
        let stages = "FROM a:1 AS b\nRUN apt-get update && apt-get install -y x\nFROM c:1\nCOPY --from=b /x /x";
        assert_eq!(advice(stages), Vec::<&str>::new());
    }

    #[test]
    fn shell_habits() {
        assert_eq!(on("RUN cd /app"), ["cd-for-workdir"]);
        assert_eq!(on("RUN cd /app && make"), ["cd-for-workdir"]);
        assert_eq!(on("RUN cd /tmp && make"), Vec::<&str>::new());
        assert_eq!(on("RUN make && (cd sub && make)"), Vec::<&str>::new());
        assert_eq!(on("RUN make && sudo make install"), ["sudo"]);
        assert_eq!(fixed("RUN sudo make install"), "RUN make install");
        assert_eq!(on("RUN sudo"), ["sudo"]);
        assert_eq!(on("RUN apk add sudo"), Vec::<&str>::new());
    }

    #[test]
    fn add_and_secrets() {
        assert_eq!(fixed("ADD a.txt /x"), "COPY a.txt /x");
        for fine in ["ADD a.tar.gz /x", "ADD https://example.com/a /x", "ADD $F /x", "ADD --unpack=false a /x", "ADD a"]
        {
            assert_eq!(on(fine), Vec::<&str>::new(), "{fine}");
        }
        assert_eq!(on("ARG NPM_TOKEN"), ["secret-in-image"]);
        assert_eq!(on("ENV DB_PASSWORD=x KEYBOARD=y PUBLIC_KEY=z TOKEN_FILE=/t"), ["secret-in-image"]);
    }

    #[test]
    fn commands_and_users() {
        assert_eq!(on("USER app\nCMD npm start"), ["shell-form"]);
        assert_eq!(on("USER app\nSHELL [\"bash\", \"-c\"]\nCMD npm start"), Vec::<&str>::new());
        assert_eq!(on("CMD [\"a\"]"), ["root-user"]);
        assert_eq!(on("USER app\nUSER 0:0\nCMD [\"a\"]"), ["root-user"]);
        assert_eq!(advice("FROM a:1 AS b\nUSER app\nFROM b\nCMD [\"a\"]"), Vec::<&str>::new());
        assert_eq!(advice("FROM gcr.io/distroless/static:nonroot\nCMD [\"a\"]"), Vec::<&str>::new());
        assert_eq!(advice("FROM scratch\nCMD [\"a\"]"), Vec::<&str>::new());
        assert_eq!(on("ARG U=root\nUSER $U\nCMD [\"a\"]"), ["root-user"]);
    }

    #[test]
    fn build_checks_can_be_skipped() {
        assert_eq!(on("# check=skip=JSONArgsRecommended\nCMD a"), ["root-user"]);
        assert_eq!(advice("# check=skip=all;error=true\nFROM a"), Vec::<&str>::new());
        assert_eq!(advice("# check=skip=WorkdirRelativePath\nFROM a"), ["unpinned-image"]);
        let codes = |text: &str| Dockerfile::new(text).problems(None).iter().map(|p| p.code).collect::<Vec<_>>();
        assert_eq!(codes("# check=skip=Other,WorkdirRelativePath\nFROM a\nWORKDIR b\nUSER"), ["missing-argument"]);
        assert_eq!(codes("FROM a\n# check=skip=all\nWORKDIR b\nLABEL a b"), ["legacy-pair"]);
    }

    #[test]
    fn unfinished_text_does_not_panic() {
        let text = "FROM é\nRUN sudo -u é \"a\\\"é && cd 'x\\\n # c\n\nRUN <<EOF\nsudo\nEOF\nADD é\nENV KEY\nCMD é\\";
        for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
            Dockerfile::new(&text[..end]).advice();
        }
    }
}
