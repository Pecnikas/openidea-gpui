"""ci.py <exe> <work> <shots> [name...]: .env, CODEOWNERS, GitLab CI and GitHub Actions, right and wrong ones."""
import shutil, sys, time
from pathlib import Path
import hunt
from hunt import Hunt

FILES = {
    ".github/workflows/good.yml": '''name: CI
on:
  push:
    branches: [main, "release/**"]
  pull_request:
  workflow_dispatch:
    inputs:
      level: { type: choice, options: [debug, info], default: info }
concurrency: { group: "ci-${{ github.ref }}", cancel-in-progress: true }
permissions: { contents: read }
env:
  LEVEL: ${{ inputs.level || 'info' }}
jobs:
  build:
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-24.04, windows-2025]
        include:
          - { os: macos-15, extra: true }
    runs-on: ${{ matrix.os }}
    outputs:
      version: ${{ steps.v.outputs.version }}
    steps:
      - uses: actions/checkout@v4
      - id: v
        shell: bash
        run: |
          echo "version=1" >> "$GITHUB_OUTPUT"
      - if: ${{ !cancelled() && matrix.extra }}
        uses: ./.github/actions/setup
        with: { level: "${{ env.LEVEL }}" }
  test:
    needs: build
    runs-on: ubuntu-latest
    container: { image: "node:22", options: --user 1001 }
    services:
      db: { image: "postgres:17", ports: ["5432:5432"] }
    steps:
      - run: echo ${{ needs.build.outputs.version }}
''',
    ".github/workflows/bad.yml": '''name: Bad
on: push
jobs:
  build:
    runs-on: ubuntu-latest
    needs: tset
    steps:
      - uses: actions/checkout@v4
      - rum: echo hi
      - run: echo ${{ github.repositry }}
  test:
    runs-on: ubuntu-latest
    timeout-minutes: abc
    needs: [deploy]
    steps:
      - uses: ./.github/actions/missing
  deploy:
    runs-on: ubuntu-latest
    needs: [test]
    steps: []
''',
    ".github/actions/setup/action.yml": '''name: Setup
description: Sets things up
inputs:
  level: { description: The level, required: false, default: info }
runs:
  using: composite
  steps:
    - run: echo "${{ inputs.level }}"
      shell: bash
''',
    "good/.gitlab-ci.yml": '''stages: [build, test, deploy]
default:
  image: alpine:3.20
  retry: { max: 2, when: [runner_system_failure] }
variables:
  LEVEL: { value: info, description: The level, options: [info, debug] }
workflow:
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event"
    - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH
include:
  - local: /ci/common.yml
  - { project: group/shared, ref: main, file: [/a.yml, /b.yml] }
  - { component: "$CI_SERVER_FQDN/group/comp/lint@1.0", inputs: { stage: test } }
.base: &base
  before_script: [echo before]
  script: [echo base]
build:
  <<: *base
  stage: build
  script:
    - !reference [.base, script]
    - make
  artifacts: { paths: [out/], expire_in: 1 week }
test:
  stage: test
  extends: .base
  needs: [{ job: build, artifacts: true }]
  parallel:
    matrix:
      - OS: [linux, windows]
  rules:
    - if: $CI_COMMIT_TAG
      when: never
    - when: on_success
deploy:
  stage: deploy
  needs: [test]
  environment: { name: production, url: "https://example.com" }
  trigger: { include: ci/child.yml, strategy: depend }
''',
    "good/ci/common.yml": "lint:\n  stage: test\n  script: [echo lint]\n",
    "bad/.gitlab-ci.yml": '''stages: [build, test]
.base:
  image: alpine
build:
  stage: biuld
  extends: .bsae
  needs: [tst]
  script: [make]
test:
  stage: test
  scirpt: [echo]
  dependencies: [nope]
  rules:
    - if: $CI_COMMIT_BRANCH
      when: sometimes
''',
    "good/.env": '''# Settings
export APP_NAME="Library app"
APP_URL=https://example.com:8080/a?b=c#frag
EMPTY=
SINGLE='no $expansion here'
FROM_OTHER="${APP_NAME} and ${MISSING:-default}"
MULTI="first
second"
JSON={"a": 1, "b": [1, 2]}
SPACED = value
ИМЯ_НЕ_ТУТ_=x
app.name=dotted
with-dash=ok
URL_WITH_HASH=abc#def
COMMENTED=value # comment
''',
    "bad/.env": '''1BAD=x
NO VALUE
DOUBLE=1
DOUBLE=2
OPEN="never closed
AFTER=1
''',
    "good/.github/CODEOWNERS": '''# GitHub
*       @octo-org/everyone
/docs/  docs@example.com @octocat
*.js    @js-owner
/apps/  @octo-org/apps
/apps/github
''',
    "good/.gitlab/CODEOWNERS": '''# GitLab
* @group/everyone
[Documentation] @docs-team
docs/
README.md @writer
^[Optional tests][2] @qa @group/sub/qa
tests/
!tests/generated/
[Roles]
config/ @@maintainer @@developers
\\#file_with_pound.rb @owner
path\\ with\\ spaces/ @space-owner
''',
    "bad/CODEOWNERS": '''/docs/ @docs
*.md nobody
!build/ @x
* @all
/nowhere/ @someone
''',
}


def prepare(root):
    for rel, text in FILES.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(text.replace("\n", "\r\n").encode("utf-8"))
    for rel in ("good/docs/a.md", "good/README.md", "good/tests/generated/x", "good/config/a", "good/apps/github/a", "good/a.js", "good/#file_with_pound.rb", "good/path with spaces/a", "bad/docs/a.md", "bad/build/a"):
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text("x\n")


def see(name, files, theme="dark", root=None):
    def only(r):
        prepare(r)
        if root:
            for p in list(r.iterdir()):
                if p.name != root:
                    shutil.rmtree(p) if p.is_dir() else p.unlink()
            for p in list((r / root).iterdir()):
                shutil.move(str(p), str(r / p.name))
    with Hunt(name, "just-app", None, prepare=only, theme=theme) as s:
        s.ui.key("alt+6")
        time.sleep(1)
        for f in files:
            s.open(f, 4)
            s.shot(f.strip("./").replace("/", "_"))


def actions():
    see("ci-actions", [".github/workflows/good.yml", ".github/workflows/bad.yml", ".github/actions/setup/action.yml"])
def good():
    see("ci-good", [".gitlab-ci.yml", ".env", ".github/CODEOWNERS", ".gitlab/CODEOWNERS"], root="good")
def bad():
    see("ci-bad", [".gitlab-ci.yml", ".env", "CODEOWNERS"], "light", root="bad")


if __name__ == "__main__":
    for n in sys.argv[4:] or ["actions", "good", "bad"]:
        globals()[n]()
