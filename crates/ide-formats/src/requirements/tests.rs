use super::*;
use std::collections::HashMap;

fn problems_in(files: &[(&str, &str)]) -> Vec<String> {
    let all: HashMap<PathBuf, String> =
        files.iter().map(|(name, text)| (Path::new("/p").join(name), (*text).to_owned())).collect();
    let text = files[0].1;
    let found = check(&Path::new("/p").join(files[0].0), text, &|p| all.get(p).cloned());
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    found.into_iter().map(|p| format!("{} `{}`: {}", line(p.span.start), &text[p.span], p.message)).collect()
}

fn problems(text: &str) -> Vec<String> {
    problems_in(&[("requirements.txt", text)])
}

#[test]
fn what_pip_reads_has_no_problems() {
    let text = "# comment\r\n--index-url https://pypi.org/simple\r\n-f ./wheels --pre\r\n--no-index\r\nflask\r\n\
                Django>=4.2,<6 ; python_version >= '3.10'  # why\r\nuvicorn[standard]==0.30.*\r\nrequests (>=2.0)\r\n\
                pip @ https://example.com/pip-24.zip\r\n./local/pkg\r\n-e .\r\n-e git+https://example.com/a.git#egg=a\r\n\
                https://example.com/a-1.0-py3-none-any.whl\r\nwheels/b-1.0.tar.gz\r\n${INTERNAL}/c.whl\r\n\
                attrs>=2,\r\narbitrary===a.b.c\r\nnumpy==1.26.4 \\\r\n    ; sys_platform == 'linux'\r\nscipy ~= 1.11 --config-settings=a=b\r\n";
    assert_eq!(problems(text), [""; 0]);
    assert_eq!(problems(""), [""; 0]);
    let hash = "a".repeat(64);
    assert_eq!(problems(&format!("six==1.16 \\\n  --hash=sha256:{hash} \\\n  --hash=sha256:{hash}\n")), [""; 0]);
}

#[test]
fn a_wrong_operator_is_explained() {
    assert_eq!(problems("flask=2.0\n"), ["1 `=`: There is no operator =; write flask==2.0."]);
    assert_eq!(problems("flask => 2.0\n"), ["1 `=>`: There is no operator =>; write flask>=2.0."]);
    assert_eq!(problems("a\nflask 2.0\n"), ["2 `2.0`: A version needs an operator; write flask==2.0."]);
    assert_eq!(problems("flask@2.0\n"), ["1 `@`: A version comes after ==; write flask==2.0."]);
    assert_eq!(problems("flask^2.0\n"), ["1 `^`: ^ is an operator of Poetry and npm; pip has ~= and >=."]);
}

#[test]
fn other_mistakes_are_the_parsers() {
    for (text, at) in [
        ("flask==\n", "1 `="),
        ("flask[async\n", "1 `"),
        ("flask>=2.0 ; python_versoin > '3'\n", "1 `python_versoin`"),
        ("flask==2.0.x.y\n", "1 `"),
        ("flask_\n", "1 `_`"),
        ("flask[a-]\n", "1 `-`"),
        ("flask[a, b.]\n", "1 `.`"),
        ("flask ; extra == 'x-'\n", "1 `-`"),
        ("é中\n", "1 `é"),
    ] {
        let found = problems(text);
        assert!(found.len() == 1 && found[0].starts_with(at), "{text}: {found:?}");
    }
}

#[test]
fn options_are_known() {
    assert_eq!(
        problems("--requirment base.txt\n"),
        ["1 `--requirment`: pip has no option --requirment for requirements files. Did you mean --requirement?"]
    );
    assert_eq!(problems("-r\n"), ["1 `-r`: -r needs a value."]);
    assert_eq!(problems("--pre yes\n"), ["1 `yes`: --pre takes no value."]);
    assert_eq!(
        problems("flask --pre\n"),
        ["1 `--pre`: --pre can't follow a requirement; pip options go on a line of their own."]
    );
}

#[test]
fn a_package_is_listed_once() {
    assert_eq!(problems("flask>=2\nFlask\n"), ["2 `Flask`: flask is already listed on line 1: flask>=2."]);
    assert_eq!(problems("zope.event\nzope-event\n").len(), 1);
    assert_eq!(problems("uvicorn\nuvicorn[standard]\n"), [""; 0]);
    let markers = "numpy<2 ; python_version < '3.9'\nnumpy>=2 ; python_version >= '3.9'\n";
    assert_eq!(problems(markers), [""; 0]);
}

#[test]
fn versions_have_to_fit_together() {
    let both = "No version of flask fits both this and flask<2 on line 1.";
    assert_eq!(problems("flask<2\nflask>=2.1\n"), [format!("2 `flask>=2.1`: {both}")]);
    let files = [
        ("dev.txt", "-r base.txt\n-c limits/all.txt\nflask==3.0\nurllib3>=2\nrequests\n"),
        ("base.txt", "flask>=2,<3\nrequests>=2\n"),
        ("limits/all.txt", "urllib3<2\n"),
    ];
    assert_eq!(
        problems_in(&files),
        [
            "3 `flask==3.0`: No version of flask fits both this and flask>=2,<3 in base.txt.",
            "4 `urllib3>=2`: No version of urllib3 fits both this and the constraint urllib3<2 in all.txt.",
        ]
    );
    assert_eq!(problems("a==1.0\na==1.0.0 ; sys_platform == 'linux'\n").len(), 1);
}

#[test]
fn included_files_exist_and_end() {
    assert_eq!(problems("-r gone.txt\n"), ["1 `gone.txt`: Could not find gone.txt."]);
    assert_eq!(problems("-r https://example.com/r.txt\n-r ${DIR}/r.txt\n"), [""; 0]);
    assert_eq!(problems("-r requirements.txt\n"), ["1 `requirements.txt`: This file includes itself."]);
    let circle = [("a.txt", "-r b.txt\n"), ("b.txt", "-r a.txt\n")];
    assert_eq!(problems_in(&circle), ["1 `b.txt`: b.txt includes this file again."]);
}

#[test]
fn only_files_of_pip_are_checked() {
    for name in
        ["requirements.txt", "requirements-dev.txt", "dev-requirements.in", "requirements/base.txt", "constraints.txt"]
    {
        assert!(is_requirements(&Path::new("/p").join(name)), "{name}");
    }
    for name in ["notes.txt", "requirementsx.txt", "requirements.md", "base.txt"] {
        assert!(!is_requirements(&Path::new("/p").join(name)), "{name}");
    }
    let prose = "The system shall be fast.\nIt shall not lose data.\nflask\n";
    assert_eq!(problems_in(&[("requirements/goals.txt", prose)]), [""; 0]);
    assert_eq!(problems_in(&[("requirements/base.txt", "flask\ndjango=4\n")]).len(), 1);
}

#[test]
fn hashes_are_whole_and_for_every_requirement() {
    let hash = "0".repeat(64);
    let found = problems(&format!("a==1 --hash=sha256:{hash}\nb==1\nc>1 --hash=sha256:{hash}\nd==1 --hash=md5:00\n"));
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0].starts_with("2 `b==1`: Other requirements have a --hash"));
    assert!(found[1].starts_with("3 `c>1`: With a --hash"));
    assert!(found[2].starts_with("4 `--hash=md5:00`: pip accepts sha256"));
}

#[test]
fn an_include_leads_to_its_file() {
    let read = |p: &Path| (p == Path::new("/p/base.txt")).then(String::new);
    let go = |text: &str, at: usize| definition(Path::new("/p/req/dev.txt"), text, at, &read).map(|d| d.1);
    assert_eq!(go("-r ../base.txt\n", 5), Some("/p/base.txt".into()));
    assert_eq!(go("--constraint=../base.txt\n", 15), Some("/p/base.txt".into()));
    assert_eq!(go("-r ../gone.txt\n", 5), None);
    assert_eq!(go("flask\n-r ../base.txt\n", 2), None);
}

#[test]
fn options_and_markers_complete() {
    let labels = |text: &str| complete(text, text.len()).into_iter().map(|i| i.label).collect::<Vec<_>>();
    assert!(labels("flask\n--re").contains(&"--requirement".to_owned()));
    assert!(labels("flask ; ").contains(&"python_version".to_owned()));
    assert!(labels("flask ; os_name == 'nt' and py").contains(&"python_version".to_owned()));
    for nothing in ["fla", "flask ; python_version ", "# -", "-r "] {
        assert_eq!(labels(nothing), [""; 0], "{nothing}");
    }
    assert!(hover("-c limits.txt", 1).unwrap().1.contains("Limit versions"));
}
