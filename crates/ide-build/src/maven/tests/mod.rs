mod duplicates;
mod effective;
mod goals;
mod inputs;
mod linkage;
mod management;
mod model;
mod navigation;
mod profiles;
mod reactor;

use crate::maven::pom::pos_at;
use ide_core::Pos;
use std::path::{Path, PathBuf};

/// `parent_chain` returns paths normalized by `dunce::canonicalize`, so the
/// expected values compared against them must go through the same call: the
/// temp dirs sit behind symlinks on macOS (`/var` → `/private/var`) and under
/// an 8.3 short name on Windows, and raw paths would not match on those runners.
fn canon(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

const PARENT: &str = r#"<project>
      <groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version>
      <packaging>pom</packaging><name>${project.artifactId} build</name>
      <modules><module>core</module><module>app</module></modules>
      <properties><junit.version>5.10.2</junit.version><maven.compiler.release>21</maven.compiler.release></properties>
      <dependencyManagement><dependencies>
        <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>${junit.version}</version><scope>test</scope></dependency>
      </dependencies></dependencyManagement>
      <build><pluginManagement><plugins>
        <plugin><artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin>
      </plugins></pluginManagement></build>
      <profiles>
        <profile><id>dev</id><activation><activeByDefault>true</activeByDefault></activation></profile>
        <profile><id>extra</id><modules><module>extra</module></modules></profile>
      </profiles>
    </project>"#;

// ---------------------------------------------------- goto declaration

/// The position of the first character of `needle` (a click on it).
fn at(text: &str, needle: &str) -> Pos {
    pos_at(text, text.find(needle).unwrap())
}

/// A parent POM and a child of it in `tmp`: the parent at `tmp/pom.xml`, the
/// child at `tmp/app/pom.xml` (found through the default `../pom.xml`).
fn write_parent_child(tmp: &Path, parent: &str, child: &str) {
    std::fs::create_dir_all(tmp.join("app")).unwrap();
    std::fs::write(tmp.join("pom.xml"), parent).unwrap();
    std::fs::write(tmp.join("app/pom.xml"), child).unwrap();
}

const CHILD_HEADER: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent</artifactId>
    <version>1.0</version>
  </parent>
  <artifactId>app</artifactId>
"#;

const PARENT_HEADER: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <groupId>com.example</groupId>
  <artifactId>parent</artifactId>
  <version>1.0</version>
"#;

/// A POM at `tmp/<rel>` with `artifactId`.
fn write_pom(tmp: &Path, rel: &str, artifact_id: &str) -> PathBuf {
    let pom = tmp.join(rel);
    std::fs::create_dir_all(pom.parent().unwrap()).unwrap();
    std::fs::write(&pom, format!("<project>\n  <artifactId>{artifact_id}</artifactId>\n</project>")).unwrap();
    canon(&pom)
}
