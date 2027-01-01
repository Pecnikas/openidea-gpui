use super::{Problem, github, gitlab};
use ide_docker::dockerfile::{Entry, Files};
use std::collections::BTreeMap;

/// A repository in memory.
struct Repo(BTreeMap<String, String>);

fn repo(files: &[(&str, &str)]) -> Repo {
    Repo(files.iter().map(|(path, text)| ((*path).to_owned(), (*text).to_owned())).collect())
}

impl Files for Repo {
    fn entry(&self, path: &str) -> Option<Entry> {
        if self.0.contains_key(path) {
            return Some(Entry::File);
        }
        self.0.keys().any(|f| f.starts_with(&format!("{path}/"))).then_some(Entry::Folder)
    }

    fn list(&self, folder: &str) -> Vec<(String, Entry)> {
        let prefix = if folder == "." { String::new() } else { format!("{folder}/") };
        let inside = self.0.keys().filter_map(|f| f.strip_prefix(&prefix));
        let entry = |rest: &str| match rest.split_once('/') {
            Some((folder, _)) => (folder.to_owned(), Entry::Folder),
            None => (rest.to_owned(), Entry::File),
        };
        let found: BTreeMap<String, Entry> = inside.map(entry).collect();
        found.into_iter().collect()
    }

    fn read(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }

    fn generated(&self, path: &str) -> bool {
        path.starts_with("generated/")
    }
}

/// `line: marked text: message -> text after the fix` of each problem.
fn shown(text: &str, found: Vec<Problem>) -> Vec<String> {
    found
        .into_iter()
        .map(|p| {
            let line = text[..p.span.start].matches('\n').count() + 1;
            let message = p.values.iter().fold(p.message.to_owned(), |m, (k, v)| m.replace(&format!("{{{k}}}"), v));
            let fix = p.fix.map(|f| format!(" -> {}", f.text)).unwrap_or_default();
            format!("{line}: {}: {message}{fix}", &text[p.span])
        })
        .collect()
}

fn gitlab(text: &str) -> Vec<String> {
    gitlab_with(text, &[])
}

fn gitlab_with(text: &str, others: &[(&str, &str)]) -> Vec<String> {
    shown(text, gitlab::check(text, gitlab::ROOT, &repo(others)).unwrap_or_default())
}

const NONE: [&str; 0] = [];

#[test]
fn a_stage_that_is_not_listed() {
    let text = "stages: [build, test]\na:\n  stage: biuld\n  script: x\nb:\n  stage: 'tets'\n  script: x\nc:\n  stage: .pre\nd:\n  stage: .post\ne:\n  stage: deploy\n";
    assert_eq!(
        gitlab(text),
        [
            "3: biuld: The pipeline has no stage 'biuld' -> build",
            "6: tets: The pipeline has no stage 'tets' -> test",
            "13: deploy: The pipeline has no stage 'deploy'",
        ]
    );
    let default = "a: {stage: build}\nb: {stage: test}\nc: {stage: deploy}\nd: {stage: .pre}\ne: {stage: delpoy}\n";
    assert_eq!(gitlab(default), ["5: delpoy: The pipeline has no stage 'delpoy' -> deploy"]);
}

#[test]
fn the_stage_of_a_template_counts_once_a_job_takes_it() {
    let template = ".base:\n  stage: biuld\n  script: x\n";
    assert_eq!(gitlab(template), NONE, "GitLab does not check what no job uses");
    let overridden = format!("{template}a:\n  extends: .base\n  stage: build\n");
    assert_eq!(gitlab(&overridden), NONE);
    let found = ["2: biuld: The pipeline has no stage 'biuld' -> build"];
    assert_eq!(gitlab(&format!("{template}a:\n  extends: .base\n")), found);
    let merged = ".base: &base\n  stage: biuld\n  script: x\na:\n  <<: *base\n";
    assert_eq!(gitlab(merged), found, "through a merge key");
}

#[test]
fn jobs_that_are_not_there() {
    let text = ".base: {script: x}\ntest:\n  extends: .bsae\nb:\n  extends: [.base, \".nothing\"]\n  needs: [tst, {job: tets}, {job: gone, optional: true}]\n  dependencies: [nope]\n  rules:\n    - needs: [tesst]\n";
    assert_eq!(
        gitlab(text),
        [
            "3: .bsae: The pipeline has no job '.bsae' -> .base",
            "5: .nothing: The pipeline has no job '.nothing'",
            "6: tst: The pipeline has no job 'tst' -> test",
            "6: tets: The pipeline has no job 'tets' -> test",
            "7: nope: The pipeline has no job 'nope'",
            "9: tesst: The pipeline has no job 'tesst' -> test",
        ]
    );
}

#[test]
fn references_to_what_is_not_there() {
    let text = "default: {image: x}\n.base:\n  script: [x]\n  variables: {A: 1}\n.more: {extends: .base}\na:\n  before_script:\n    - !reference [.bsae, script]\n    - !reference [.base, scritp]\n    - !reference [.base, script]\n    - !reference [.more, script]\n    - !reference [default, image]\n    - !reference [.base, variables, B]\n  script: !reference [.more, script]\n";
    assert_eq!(
        gitlab(text),
        [
            "8: .bsae: The pipeline has no job '.bsae' -> .base",
            "9: scritp: '.base' has no key 'scritp' -> script",
            "13: B: '.base.variables' has no key 'B'",
        ]
    );
}

#[test]
fn a_reference_is_no_list_of_names() {
    let text = ".n: {needs: [a], list: &list !reference [.n, needs]}\na: {script: x}\nb:\n  needs: !reference [.n, needs]\nc:\n  needs: [!reference [.n, needs]]\nd:\n  needs: *list\n  stage: test\n";
    assert_eq!(gitlab(text), NONE);
}

#[test]
fn jobs_and_templates_that_go_in_circles() {
    let text = ".a: {extends: .b}\n.b: {extends: .a}\n.c: {extends: .b}\nx: {needs: [y], script: a}\ny: {needs: [{job: x}], script: a}\nz: {needs: [x], script: a}\nself: {needs: [self], script: a}\n";
    assert_eq!(
        gitlab(text),
        [
            "1: .b: Cyclic 'extends': .a → .b → .a",
            "2: .a: Cyclic 'extends': .b → .a → .b",
            "4: y: Cyclic job dependency: x → y → x",
            "5: x: Cyclic job dependency: y → x → y",
            "7: self: Cyclic job dependency: self → self",
        ]
    );
}

/// Every kind of a name that is not there, but for the stage.
const UNKNOWN: &str = "a:\n  extends: .gone\n  needs: [gone]\n  dependencies: [gone]\n  script: [!reference [.gone, script]]\n  stage: gone\n";

#[test]
fn names_may_come_from_an_include_that_is_not_here() {
    for include in [
        "remote: https://example.com/ci.yml",
        "project: group/ci\n    file: /ci.yml",
        "template: Auto-DevOps.gitlab-ci.yml",
        "component: $CI_SERVER_FQDN/group/component@1.0",
        "local: missing.yml",
        "local: ci/$NAME.yml",
    ] {
        assert_eq!(gitlab(&format!("include:\n  - {include}\n{UNKNOWN}")), NONE, "{include}");
    }
    assert_eq!(gitlab(&format!("include: https://example.com/ci.yml\n{UNKNOWN}")), NONE);
    assert_eq!(gitlab(UNKNOWN).len(), 5);
    // The file's own list of stages and its own circles stay what they are.
    let own = "include: {template: x.yml}\nstages: [build]\na: {stage: biuld, needs: [b]}\nb: {stage: build, needs: [a]}\nc: {extends: .remote}\n";
    assert_eq!(
        gitlab(own),
        [
            "3: biuld: The pipeline has no stage 'biuld' -> build",
            "3: b: Cyclic job dependency: a → b → a",
            "4: a: Cyclic job dependency: b → a → b",
        ]
    );
}

#[test]
fn local_includes_are_read() {
    let text = "include:\n  - local: /ci/base.yml\n  - '/ci/jobs/*.yml'\na:\n  stage: check\n  extends: .base\n  needs: [lint, lnit, deep]\n";
    let files = [
        ("ci/base.yml", "include: ci/more.yml\n.base: {script: x}\n"),
        ("ci/more.yml", "stages: [check]\n"),
        ("ci/jobs/lint.yml", "lint: {stage: check, script: x}\n"),
        ("ci/jobs/sub/deep.yml", "deep: {stage: check}\n"),
    ];
    assert_eq!(
        gitlab_with(text, &files),
        [
            "7: lnit: The pipeline has no job 'lnit' -> lint",
            "7: deep: The pipeline has no job 'deep'", // `*` stays in its folder
        ]
    );
    let all = text.replace("*.yml", "**.yml");
    assert_eq!(gitlab_with(&all, &files), ["7: lnit: The pipeline has no job 'lnit' -> lint"]);
    let broken = [("ci/base.yml", "a: [\n"), files[2]];
    assert_eq!(gitlab_with(text, &broken), NONE, "what does not parse may hold any name");
}

#[test]
fn an_included_file_is_a_part_of_its_pipeline() {
    let root = "include: [ci/a.yml]\nstages: [build]\n.base: {script: x}\n";
    let text = "a:\n  extends: .base\n  stage: biuld\nb:\n  extends: .bsae\n";
    let check = |root: &str, path: &str| {
        let files = repo(&[(gitlab::ROOT, root), (path, "old: 1")]);
        shown(text, gitlab::check(text, path, &files).unwrap_or_default())
    };
    let found =
        ["3: biuld: The pipeline has no stage 'biuld' -> build", "5: .bsae: The pipeline has no job '.bsae' -> .base"];
    assert_eq!(check(root, "ci/a.yml"), found);
    assert_eq!(check(root, "ci/other.yml"), NONE, "nobody knows what includes it");
    assert_eq!(check(root, "sub/.gitlab-ci.yml"), NONE);
    let alone = shown(text, gitlab::check(text, "ci/a.yml", &repo(&[])).unwrap_or_default());
    assert_eq!(alone, NONE, "without a pipeline");
    assert_eq!(
        shown(text, gitlab::check(text, "sub/.gitlab-ci.yml", &repo(&[])).unwrap_or_default()).len(),
        3,
        "a pipeline of its own"
    );
}

#[test]
fn names_gitlab_makes_or_takes_from_elsewhere() {
    let text = "test:\n  parallel:\n    matrix:\n      - OS: [linux]\nunit: {parallel: 3, script: x}\npages: {script: x}\nb:\n  stage: $STAGE\n  needs:\n    - 'test: [linux]'\n    - unit 2/3\n    - pages\n    - $JOB\n    - pipeline: $PARENT\n      job: gone\n    - project: a/b\n      job: gone\n      ref: main\n    - job: test\n      parallel: {matrix: [{OS: linux}]}\n    - job: gone\n      optional: true\n";
    assert_eq!(gitlab(text), NONE);
}

#[test]
fn inputs_make_names_that_are_not_known() {
    let text = format!(
        "spec:\n  inputs:\n    job:\n      default: a\n---\n\"$[[ inputs.job ]]-build\": {{script: x}}\n{UNKNOWN}"
    );
    let found = gitlab(&text);
    assert_eq!(found, NONE);
    let stages = "spec:\n  inputs: {stages: {type: array}}\n---\nstages: $[[ inputs.stages ]]\na: {stage: any, script: x}\nb: {stage: $[[ inputs.stage ]], script: x}\n";
    assert_eq!(gitlab(stages), NONE);
    let sure = "spec:\n  inputs: {env: {}}\n---\nstages: [build]\na: {stage: biuld, script: x}\n";
    assert_eq!(gitlab(sure), ["5: biuld: The pipeline has no stage 'biuld' -> build"]);
}

#[test]
fn windows_line_ends_and_cyrillic_names() {
    let text = "stages:\n  - сборка\n  - проверка\n.основа:\n  script:\n    - echo 😀\nсобрать проект:\n  stage: збоорка\n  extends: .осново\nпроверить:\n  stage: проверка\n  needs: [\"собрать проэкт\"]\n  script: [!reference [.основа, scrip]]\n";
    let expected = [
        "8: збоорка: The pipeline has no stage 'збоорка' -> сборка",
        "9: .осново: The pipeline has no job '.осново' -> .основа",
        "12: собрать проэкт: The pipeline has no job 'собрать проэкт' -> собрать проект",
        "13: scrip: '.основа' has no key 'scrip' -> script",
    ];
    assert_eq!(gitlab(text), expected);
    assert_eq!(gitlab(&text.replace('\n', "\r\n")), expected);
}

#[test]
fn a_fix_is_written_so_that_yaml_reads_it_back() {
    let job = "'it''s: one': {script: x}\n";
    assert_eq!(gitlab(&format!("{job}b: {{needs: [its one]}}\n"))[0].split(" -> ").nth(1), Some("'it''s: one'"));
    assert_eq!(gitlab(&format!("{job}b: {{needs: ['its one']}}\n"))[0].split(" -> ").nth(1), Some("it''s: one"));
    assert_eq!(gitlab(&format!("{job}b: {{needs: [\"its one\"]}}\n"))[0].split(" -> ").nth(1), Some("it's: one"));
}

fn workflow(text: &str) -> Vec<String> {
    workflow_with(text, &[])
}

fn workflow_with(text: &str, files: &[(&str, &str)]) -> Vec<String> {
    shown(text, github::check(text, github::Kind::Workflow, &repo(files)))
}

/// The problems of `run: echo <expression>` in a step after the first one.
fn step(expression: &str) -> Vec<String> {
    let text = format!(
        "on:\n  workflow_dispatch:\n    inputs: {{level: {{}}}}\n  workflow_call:\n    inputs: {{version: {{}}}}\nenv: {{TOP: 1}}\njobs:\n  build:\n    outputs: {{image: x}}\n    runs-on: x\n  other:\n    runs-on: x\n  call:\n    uses: a/b/.github/workflows/c.yml@v1\n  test:\n    needs: [build, call]\n    strategy:\n      matrix:\n        os: [a]\n        include: [{{extra: 1}}]\n    env: {{JOB: 1}}\n    steps:\n      - id: first\n        uses: actions/checkout@v4\n        env: {{OWN: 1}}\n      - run: echo {expression}\n        env: {{MINE: 1}}\n"
    );
    workflow(&text).into_iter().map(|p| p.split_once(": ").unwrap().1.to_owned()).collect()
}

#[test]
fn properties_that_contexts_do_not_have() {
    for (expression, found) in [
        ("${{ github.repositry }}", "repositry: 'github' has no 'repositry' -> repository"),
        ("${{ github['evnt_name'] }}", "evnt_name: 'github' has no 'evnt_name' -> event_name"),
        ("${{ format('{0}', runner.so) }}", "so: 'runner' has no 'so' -> os"),
        ("${{ needs.biuld.outputs.image }}", "biuld: 'needs' has no 'biuld' -> build"),
        ("${{ needs.other.result }}", "other: Job 'other' is not in the 'needs' of this job"),
        ("${{ needs.build.output.image }}", "output: 'needs.build' has no 'output' -> outputs"),
        ("${{ needs.build.outputs.imgae }}", "imgae: 'needs.build.outputs' has no 'imgae' -> image"),
        ("${{ steps.frist.outputs.ref }}", "frist: 'steps' has no 'frist' -> first"),
        ("${{ steps.first.outptus.ref }}", "outptus: 'steps.first' has no 'outptus' -> outputs"),
        ("${{ inputs.levle }}", "levle: 'inputs' has no 'levle' -> level"),
        ("${{ matrix.so }}", "so: 'matrix' has no 'so' -> os"),
        ("${{ env.TPO }}", "TPO: 'env' has no 'TPO' -> TOP"),
    ] {
        assert_eq!(step(expression), [found], "{expression}");
    }
}

#[test]
fn what_a_run_may_know_is_left_alone() {
    for expression in [
        "${{ GitHub.Repository }} ${{ github.event.anything.at.all }} ${{ github.step_summary }} ${{ runner.workspace }}",
        "${{ needs.call.outputs.anything }} ${{ needs.build.result }} ${{ needs.*.result }}",
        "${{ steps.first.outputs.anything }} ${{ steps['first'].conclusion }} ${{ steps.*.outcome }}",
        "${{ inputs.level }} ${{ inputs.version }} ${{ matrix.os }} ${{ matrix.extra }} ${{ matrix[inputs.level] }}",
        "${{ env.TOP }} ${{ env.JOB }} ${{ env.MINE }} ${{ env.RUNNER_OS }} ${{ env[matrix.os] }}",
        "${{ secrets.ANY }} ${{ vars.ANY }} ${{ 'github.repositry' }} ${{ toJSON(github) }} github.repositry",
        "${{ fromJSON(inputs.level).github.repositry }} ${{ unknown.thing }} ${{ contains('it''s', github.ref) }}",
        "${{ 1.5 > 0x1f }} ${{ github.ref",
    ] {
        assert_eq!(step(expression), NONE, "{expression}");
    }
}

#[test]
fn variables_that_a_step_may_have_set() {
    let text = |before: &str| {
        format!(
            "on: push\njobs:\n  a:\n    steps:\n      - {before}\n      - if: env.LATER\n        run: echo ${{{{ env.NOPE }}}}\n"
        )
    };
    for step in ["run: echo A=1 >> $GITHUB_ENV", "run: ./configure", "uses: some/action@v1", "uses: ./local"] {
        let found = workflow_with(&text(step), &[("local/action.yml", "")]);
        assert_eq!(found, NONE, "{step}");
    }
    assert_eq!(
        workflow(&text("uses: actions/checkout@v4")),
        ["6: LATER: 'env' has no 'LATER'", "7: NOPE: 'env' has no 'NOPE'"]
    );
    let outputs = "on: push\njobs:\n  a:\n    outputs: {x: '${{ env.SET }}'}\n    steps:\n      - run: make\n";
    assert_eq!(workflow(outputs), NONE, "read after the steps");
}

#[test]
fn names_that_may_be_missing_on_purpose() {
    for expression in
        ["${{ matrix.any || 'x' }}", "${{ !matrix.any }}", "${{ inputs.any || env.TOP }}", "${{ !env.ANY }}"]
    {
        assert_eq!(step(expression), NONE, "{expression}");
    }
    assert_eq!(step("${{ matrix.any != 'x' }}"), ["any: 'matrix' has no 'any'"]);
    assert_eq!(step("${{ github.any || 'x' }}"), ["any: 'github' has no 'any'"], "never there");
}

#[test]
fn a_job_sees_what_its_needs_wait_for() {
    let text = "on: push\njobs:\n  a:\n    outputs: {x: 1}\n  b: {needs: a}\n  c:\n    needs: [b]\n    if: needs.a.outputs.x && needs.d.result\n  d: {needs: c}\n";
    assert_eq!(workflow(text), ["8: d: Job 'd' is not in the 'needs' of this job"]);
}

#[test]
fn steps_that_several_jobs_share() {
    let text = "on: push\njobs:\n  a:\n    steps: &steps # all jobs\n      - if: env.B && github.nothing\n        run: echo ${{ matrix.os }}\n  b:\n    env: {B: 1}\n    strategy: {matrix: {os: [x]}}\n    steps: *steps\n  c:\n    steps:\n      - &one\n        run: echo ${{ steps.any.outcome }}\n      - run: &script echo ${{ needs.any.result }}\n      - run: echo ${{ matrix.os }}\n";
    assert_eq!(workflow(text), ["5: nothing: 'github' has no 'nothing'", "16: os: 'matrix' has no 'os'"]);
}

#[test]
fn names_that_are_put_together() {
    for job in [
        "strategy: {matrix: '${{ fromJSON(needs.x.outputs.m) }}'}\n    needs: x",
        "strategy: {matrix: {include: '${{ fromJSON(github.event.inputs.m) }}'}}",
        "strategy: {matrix: {include: [\"${{ fromJSON('{}') }}\"]}}",
        "strategy: '${{ fromJSON(github.event.inputs.m) }}'",
    ] {
        let text = format!(
            "on: push\njobs:\n  x:\n    outputs: {{m: 1}}\n    steps: []\n  a:\n    {job}\n    runs-on: ${{{{ matrix.any }}}}\n"
        );
        assert_eq!(workflow(&text), NONE, "{job}");
    }
    let on = "on: [push, workflow_call]\njobs:\n  a:\n    runs-on: ${{ inputs.os }}\n";
    assert_eq!(workflow(on), ["4: os: 'inputs' has no 'os'"]);
    let broken = "on: push\njobs:\n  a: [\n    runs-on: ${{ github.nothing }}\n";
    assert_eq!(workflow(broken), NONE, "a file that does not parse");
    assert_eq!(workflow("name: ${{ github.nothing }}\n"), NONE, "no workflow");
}

#[test]
fn every_way_to_write_an_expression() {
    let text = "on: push\njobs:\n  a:\n    if: github.evnt && 'github.x'\n    name: \"\\\"${{ github.evnt }}\\\"\"\n    runs-on: '${{ github[''evnt''] }} ${{ github.evnt == ''a'' }}'\n    steps:\n      - if: ${{ github.evnt }}\n        run: |\n          # кириллица\n          echo ${{ github.evnt }}\n      - run: >-\n          echo ${{\n            github.evnt }}\n";
    let lines: Vec<String> = workflow(text).iter().map(|p| p.split(" has").next().unwrap().to_owned()).collect();
    let at = |line: u32| format!("{line}: evnt: 'github'");
    // `[''evnt'']` is read, but a blank stands in its name for the second quote.
    assert_eq!(lines, [at(4), at(5), at(6), at(8), at(11), at(14)]);
    let windows = text.replace('\n', "\r\n");
    let found: Vec<String> = workflow(&windows).iter().map(|p| p.split(" has").next().unwrap().to_owned()).collect();
    assert_eq!(found, lines);
}

#[test]
fn local_actions_and_workflows_that_are_not_there() {
    let files = [
        (".github/actions/setup/action.yml", "runs: {using: node20}"),
        (".github/actions/image/Dockerfile", ""),
        (".github/workflows/build.yaml", "on: workflow_call"),
    ];
    let text = "on: push\njobs:\n  a:\n    steps:\n      - uses: actions/checkout@v4\n      - uses: ./.github/actions/setup\n      - uses: ./.github/actions/image/\n      - run: make\n      - uses: './.github/actions/setpu'\n      - uses: ./.github/actions/missing\n  b:\n    uses: ./.github/workflows/biuld.yaml\n  c:\n    uses: ./.github/workflows/build.yaml\n  d:\n    uses: a/b/.github/workflows/x.yml@v1\n";
    assert_eq!(
        workflow_with(text, &files),
        [
            "9: ./.github/actions/setpu: The repository has no action './.github/actions/setpu' -> ./.github/actions/setup",
            "10: ./.github/actions/missing: The repository has no action './.github/actions/missing'",
            "12: ./.github/workflows/biuld.yaml: The repository has no workflow './.github/workflows/biuld.yaml' -> ./.github/workflows/build.yaml",
        ]
    );
}

#[test]
fn actions_that_steps_can_bring() {
    let job = |on: &str, before: &str, uses: &str| {
        let text = format!("on: {on}\njobs:\n  a:\n    steps:\n      - {before}\n      - uses: {uses}\n");
        let files = [(".gitmodules", "[submodule \"x\"]\n\tpath = vendor/x\n"), ("get/action.yml", "git clone")];
        workflow_with(&text, &files).len()
    };
    let missing = "./.github/actions/x";
    assert_eq!(job("push", "uses: actions/checkout@v4", missing), 1);
    for before in [
        "uses: actions/checkout@v4\n        with: {repository: a/b}",
        "uses: actions/checkout@v4\n        with: {path: .github/actions/x}",
        "uses: actions/download-artifact@v4",
        "run: git clone https://example.com/x",
        "run: mkdir .github/actions/x",
        "uses: ./get",
    ] {
        assert_eq!(job("push", before, missing), 0, "{before}");
    }
    assert_eq!(job("push", "run: npm run build", "./dist"), 0, "made by a build");
    assert_eq!(job("push", "uses: actions/checkout@v4", "./generated/x"), 0, "ignored by Git");
    assert_eq!(job("push", "uses: actions/checkout@v4", "./vendor/x/action"), 0, "a submodule");
    assert_eq!(job("workflow_call", "uses: actions/checkout@v4", missing), 0, "of the repository that calls");
    assert_eq!(job("push", "uses: actions/checkout@v4", "./${{ matrix.any }}"), 1, "only the matrix is missing");
}

#[test]
fn a_needed_job_has_a_fix() {
    let text = "on: push\njobs:\n  build: {}\n  a: {needs: biuld}\n  b: {needs: [Build, \"nothing\", 'biudl']}\n";
    let fixes: Vec<_> = github::needs_fixes(text).into_iter().map(|f| (text[f.span].to_owned(), f.text)).collect();
    assert_eq!(fixes, [("biuld".into(), "build".into()), ("biudl".into(), "build".into())] as [(String, String); 2]);
}

#[test]
fn outputs_that_local_files_declare() {
    let files = [
        ("a/action.yml", "outputs: {version: {value: x}}\nruns: {using: composite, steps: []}\n"),
        ("b/action.yml", "outputs: {version: {}}\nruns: {using: node20, main: x.js}\n"),
        (".github/workflows/w.yml", "on:\n  workflow_call:\n    outputs: {image: {value: x}}\n"),
    ];
    let text = "on: push\njobs:\n  w:\n    uses: ./.github/workflows/w.yml\n  a:\n    needs: w\n    name: ${{ needs.w.outputs.image }} ${{ needs.w.outputs.imgae }}\n    steps:\n      - id: a\n        uses: ./a\n      - id: b\n        uses: ./b\n      - run: ${{ steps.a.outputs.version }} ${{ steps.a.outputs.verison }} ${{ steps.b.outputs.any }}\n";
    assert_eq!(
        workflow_with(text, &files),
        [
            "7: imgae: 'needs.w.outputs' has no 'imgae' -> image",
            "13: verison: 'steps.a.outputs' has no 'verison' -> version",
        ]
    );
}

#[test]
fn the_outputs_of_a_called_workflow() {
    let text = "on:\n  workflow_call:\n    outputs:\n      image:\n        description: ${{ github.nothing }}\n        value: ${{ jobs.a.outputs.iamge }}\njobs:\n  a:\n    outputs: {image: x}\n";
    assert_eq!(workflow(text), ["6: iamge: 'jobs.a.outputs' has no 'iamge' -> image"]);
}

#[test]
fn a_composite_action() {
    let text = "description: ${{ github.nothing }}\ninputs: {token: {}}\noutputs:\n  a: {value: '${{ steps.tow.outputs.x }}'}\nruns:\n  using: composite\n  steps:\n    - id: two\n      run: echo ${{ inputs.tokne }} ${{ env.ANY }} ${{ matrix.any }} ${{ github.nothing }}\n    - uses: ./missing\n      with: {a: '${{ inputs.undeclared }}'}\n";
    assert_eq!(
        shown(text, github::check(text, github::Kind::Action, &repo(&[]))),
        [
            "4: tow: 'steps' has no 'tow' -> two",
            "9: tokne: 'inputs' has no 'tokne' -> token",
            "9: nothing: 'github' has no 'nothing'",
        ]
    );
}
