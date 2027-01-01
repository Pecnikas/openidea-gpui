use crate::maven::effective::{parse_coords, parse_dependency_tree, parse_effective_pom};
use crate::maven::model::{MavenDependency, Omission};

#[test]
fn effective_pom_projects() {
    let text = r#"<?xml version="1.0"?><projects>
          <project><parent><groupId>demo</groupId><artifactId>p</artifactId><version>1</version></parent>
            <artifactId>core</artifactId>
            <dependencies><dependency><groupId>j</groupId><artifactId>junit</artifactId><version>5</version><scope>test</scope></dependency></dependencies>
            <build><plugins><plugin><artifactId>maven-clean-plugin</artifactId><version>3.2.0</version>
              <executions><execution><id>default-clean</id><phase>clean</phase><goals><goal>clean</goal></goals></execution></executions>
            </plugin></plugins></build>
          </project>
          <project><groupId>demo</groupId><artifactId>p</artifactId></project>
        </projects>"#;
    let projects = parse_effective_pom(text);
    assert_eq!(projects.len(), 2);
    let (key, plugins, deps) = &projects[0];
    assert_eq!(key, "demo:core");
    assert_eq!((plugins[0].prefix.as_str(), plugins[0].version.as_deref()), ("clean", Some("3.2.0")));
    assert_eq!(plugins[0].goals, ["clean", "help"]);
    assert_eq!((deps[0].artifact_id.as_str(), deps[0].scope.as_str()), ("junit", "test"));
    assert_eq!(projects[1].0, "demo:p");
}

#[test]
fn dependency_tree_output() {
    let out = "\
[INFO] --- dependency:3.7.0:tree (default-cli) @ multi-parent ---
[INFO] demo:multi-parent:pom:1.0-SNAPSHOT
[INFO]
[INFO] --- dependency:3.7.0:tree (default-cli) @ core ---
[INFO] demo:core:jar:1.0-SNAPSHOT
[INFO] +- org.junit.jupiter:junit-jupiter:jar:5.10.2:test
[INFO] |  +- org.junit.jupiter:junit-jupiter-api:jar:5.10.2:test
[INFO] |  |  \\- org.opentest4j:opentest4j:jar:1.3.0:test
[INFO] |  \\- org.junit.jupiter:junit-jupiter-engine:jar:5.10.2:test
[INFO] \\- com.x:native:jar:linux:1.0:compile (optional)
[INFO] ------------------------------------------------------------------------
[INFO] --- dependency:3.10.0:tree (default-cli) @ app ---
[INFO] Loaded 74 auto-discovered prefixes for remote repository apache.snapshots (prefixes-apache.snapshots.txt)
[INFO] demo:app:jar:1.0-SNAPSHOT
[INFO] \\- demo:core:jar:1.0-SNAPSHOT:compile
";
    let trees = parse_dependency_tree(out);
    let keys: Vec<&str> = trees.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["demo:multi-parent", "demo:core", "demo:app"]);
    assert!(trees[0].1.is_empty());
    let core = &trees[1].1;
    assert_eq!(core.len(), 2);
    assert_eq!(core[0].artifact_id, "junit-jupiter");
    let kids: Vec<&str> = core[0].children.iter().map(|d| d.artifact_id.as_str()).collect();
    assert_eq!(kids, ["junit-jupiter-api", "junit-jupiter-engine"]);
    assert_eq!(core[0].children[0].children[0].artifact_id, "opentest4j");
    let native = &core[1];
    assert_eq!(
        (native.classifier.as_deref(), native.version.as_deref(), native.optional),
        (Some("linux"), Some("1.0"), true)
    );
    assert_eq!(trees[2].1[0].scope, "compile");
}

/// `mvn org.apache.maven.plugins:maven-dependency-plugin:3.8.1:tree -Dverbose` on a project
/// whose libraries ask for different commons-lang3 / commons-text / guava versions.
#[test]
fn verbose_dependency_tree_output() {
    let trees = parse_dependency_tree(include_str!("../../../testdata/dependency-tree-verbose.txt"));
    assert_eq!(trees.len(), 1);
    let (key, deps) = &trees[0];
    assert_eq!(key, "demo:conflict-demo");
    let direct: Vec<&str> = deps.iter().map(|d| d.artifact_id.as_str()).collect();
    assert_eq!(direct, ["hamcrest-core", "commons-text", "commons-configuration2", "guava", "guice", "junit"]);
    assert!(deps.iter().all(MavenDependency::resolved));

    let config = &deps[2].children;
    let lang3 = &config[0];
    assert_eq!(
        (lang3.artifact_id.as_str(), lang3.version.as_deref(), lang3.omitted, lang3.conflict_with.as_deref()),
        ("commons-lang3", Some("3.14.0"), Some(Omission::Conflict), Some("3.12.0"))
    );
    assert_eq!(lang3.scope, "compile");
    let logging = &config[2];
    assert_eq!(
        (logging.version.as_deref(), logging.managed_from.as_deref(), logging.omitted),
        (Some("1.2"), Some("1.3.0"), None)
    );
    let guava = &deps[4].children[2];
    assert_eq!((guava.version.as_deref(), guava.conflict_with.as_deref()), (Some("30.1-jre"), Some("32.1.3-jre")));
    let hamcrest = &deps[5].children[0];
    assert_eq!((hamcrest.omitted, hamcrest.scope.as_str()), (Some(Omission::Duplicate), "test"));
    assert_eq!(deps[1].children[0].omitted, None, "the winning commons-lang3");
}

#[test]
fn verbose_annotations() {
    // (line, omitted, conflict winner, managed from, optional)
    type Case<'a> = (&'a str, Option<Omission>, Option<&'a str>, Option<&'a str>, bool);
    let cases: &[Case] = &[
        ("(g:a:jar:1:compile - omitted for cycle)", Some(Omission::Cycle), None, None, false),
        (
            "(g:a:jar:1:compile - version managed from 0.9; omitted for duplicate)",
            Some(Omission::Duplicate),
            None,
            Some("0.9"),
            false,
        ),
        ("g:a:jar:1:compile (optional)", None, None, None, true),
        (
            "(g:a:jar:1:runtime (optional) - omitted for conflict with 2)",
            Some(Omission::Conflict),
            Some("2"),
            None,
            true,
        ),
        (
            "(g:a:jar:1:compile - scope updated from runtime; omitted for duplicate)",
            Some(Omission::Duplicate),
            None,
            None,
            false,
        ),
        ("g:a:jar:1:compile (version managed from 0.9; scope managed from runtime)", None, None, Some("0.9"), false),
    ];
    for (line, omitted, winner, managed, optional) in cases {
        let d = parse_coords(line).unwrap();
        assert_eq!(
            (d.omitted, d.conflict_with.as_deref(), d.managed_from.as_deref(), d.optional),
            (*omitted, *winner, *managed, *optional),
            "{line}"
        );
        assert_eq!((d.group_id.as_str(), d.version.as_deref()), ("g", Some("1")), "{line}");
    }
}
