use super::*;
use crate::RunConfig;
use crate::java::tomcat::artifact::{
    artifact_is_current, artifact_module_dir, copy_tree, deployment, deployment_configs, explode, state_dir,
    sync_outputs, web_sources,
};
use crate::java::tomcat::console::{deployment_action, deployment_info, read_log};
use crate::java::tomcat::context::{context_name, context_xml, deployed_context_xml, descriptor_context_path};
use crate::java::tomcat::installation::{
    base_dir, effective_base_dir, parse_idea_app_servers, read_server_xml_ports, validate_home,
};
use crate::java::tomcat::runtime::{prepare, update};
use crate::java::tomcat::server_xml::{
    InlineContexts, TomcatPorts, patch_catalina_properties, patch_server_xml, patch_server_xml_with_ports,
    strip_inline_contexts,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
fn archive(path: &Path, entries: &[(&str, &str)]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}
#[test]
fn explodes_wars_with_multibyte_path_components() {
    let tmp = tempfile::tempdir().unwrap();
    let war = tmp.path().join("app.war");
    let entries = [
        ("bdms300-front/dist/img/ZC机柜.jpg", "reported case"),
        ("img/A机柜.jpg", "one ASCII byte"),
        ("img/😀.jpg", "four-byte character"),
        ("img/abé.jpg", "two-byte character"),
        ("ZC机柜/index.jsp", "multibyte directory"),
        ("img/普通.jpg", "character boundary"),
    ];
    archive(&war, &entries);
    for resources_only in [false, true] {
        let destination = tmp.path().join(format!("out-{resources_only}"));
        explode(&war, &destination, resources_only).unwrap();
        for (name, text) in entries {
            assert_eq!(fs::read_to_string(destination.join(name)).unwrap(), text, "{name}");
        }
    }
}

#[test]
fn rejects_war_path_traversal() {
    let tmp = tempfile::tempdir().unwrap();
    let war = tmp.path().join("app.war");
    archive(&war, &[("../escape.txt", "outside")]);
    assert!(explode(&war, &tmp.path().join("out"), false).is_err());
    assert!(!tmp.path().join("escape.txt").exists());
}

#[cfg(windows)]
#[test]
fn rejects_war_reserved_device_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let war = tmp.path().join("app.war");
    for name in ["CON.txt", "NUL", "COM1.txt", "LPT¹", "img/aux.jpg"] {
        archive(&war, &[(name, "device")]);
        assert!(explode(&war, &tmp.path().join("out"), false).is_err(), "{name}");
    }
}

#[test]
fn keeps_the_apps_own_context_descriptor() {
    let tmp = tempfile::tempdir().unwrap();
    let app = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Context path=\"/old\" docBase=\"old\" reloadable=\"false\" antiResourceLocking=\"true\">\n  <!-- JNDI -->\n  <Resource name=\"jdbc/x\" auth=\"Container\" type=\"javax.sql.DataSource\" url=\"jdbc:h2:mem:a;b=&amp;c\"/>\n  <Environment name=\"mode\" value=\"dev\" type=\"java.lang.String\"/>\n</Context>\n";
    let dir = tmp.path().join("web app");
    fs::create_dir_all(dir.join("META-INF")).unwrap();
    fs::write(dir.join("META-INF/context.xml"), app).unwrap();
    let war = tmp.path().join("app.war");
    archive(&war, &[("META-INF/context.xml", app), ("index.jsp", "")]);
    for doc in [&dir, &war] {
        let xml = deployed_context_xml(doc, true);
        let doc_base = escape(&doc.to_string_lossy());
        assert!(
            xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Context antiResourceLocking=\"true\""),
            "{xml}"
        );
        assert!(xml.contains(&format!("docBase=\"{doc_base}\" reloadable=\"true\">")), "{xml}");
        assert!(!xml.contains("/old") && !xml.contains("\"old\"") && !xml.contains("\"false\""), "{xml}");
        assert!(xml.contains("<!-- JNDI -->"));
        assert!(xml.contains("<Resource name=\"jdbc/x\" auth=\"Container\" type=\"javax.sql.DataSource\" url=\"jdbc:h2:mem:a;b=&amp;c\"/>"));
        assert!(xml.contains("<Environment name=\"mode\""));
        assert!(xml.trim_end().ends_with("</Context>"));
    }

    fs::write(dir.join("META-INF/context.xml"), "<Context/>").unwrap();
    let doc_base = escape(&dir.to_string_lossy());
    assert_eq!(deployed_context_xml(&dir, false), format!("<Context docBase=\"{doc_base}\" reloadable=\"false\"/>"));
    // Unreadable or not a context: the IDE's own descriptor, as before.
    for broken in ["<Context><Resource></Context>", "<Server/>", ""] {
        fs::write(dir.join("META-INF/context.xml"), broken).unwrap();
        assert_eq!(deployed_context_xml(&dir, false), context_xml(&dir, false), "{broken}");
    }
    let plain = tmp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    assert_eq!(deployed_context_xml(&plain, true), context_xml(&plain, true));
    let bare = tmp.path().join("bare.war");
    archive(&bare, &[("index.jsp", "")]);
    assert_eq!(deployed_context_xml(&bare, true), context_xml(&bare, true));
}
fn config() -> RunConfig {
    RunConfig {
        id: "local:demo".into(),
        name: "Tomcat".into(),
        kind: "tomcat".into(),
        command: "catalina".into(),
        args: vec!["run".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("java-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}
#[test]
fn validates_home_and_reads_version() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(validate_home(tmp.path()).is_err());
    fs::create_dir_all(tmp.path().join("bin")).unwrap();
    fs::write(tmp.path().join("bin/catalina.bat"), "").unwrap();
    archive(
        &tmp.path().join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1.61\n")],
    );
    assert_eq!(validate_home(tmp.path()).unwrap().version, "Apache Tomcat/10.1.61");
}
#[test]
fn patches_ports_without_changing_comments_and_escapes_context() {
    let xml = "<Server port='8005' shutdown='SHUTDOWN'><!-- <Connector port=\"8080\"/> --><Service><Connector port='8080' protocol='HTTP/1.1'/><Connector port='8009' protocol='AJP/1.3'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    let patched = patch_server_xml(xml, 18080, 18005, "SECRET").unwrap();
    assert!(patched.contains("port=\"18080\""));
    assert!(patched.contains("port=\"18005\""));
    assert!(!patched.contains("port=\"8009\""));
    assert!(patched.contains("<!-- <Connector port=\"8080\"/> -->"));
    assert_eq!(context_name("/").unwrap(), "ROOT");
    assert_eq!(context_name("/a/b").unwrap(), "a#b");
    for path in ["../escape", "/../escape", "/x#y", "/a//b", "/a/"] {
        assert!(context_name(path).is_err());
    }
    assert!(context_xml(Path::new("/tmp/a & b/\"web\""), false).contains("a &amp; b/&quot;web&quot;"));
}
#[test]
fn constructs_platform_commands_without_splitting_paths() {
    let home = if cfg!(windows) { Path::new("C:/some path/tomcat") } else { Path::new("/some path/tomcat") };
    assert_eq!(
        script_command(home, false, "run"),
        ("sh".into(), vec![home.join("bin/catalina.sh").to_string_lossy().into_owned(), "run".into()])
    );
    let (command, args) = script_command(home, true, "run");
    assert_eq!(command, format!("\"{}\" run", home.join("bin/catalina.bat").display()));
    assert!(args.is_empty());
}
#[test]
fn resolves_manual_deployments_and_synchronizes_war_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let war = tmp.path().join("web app.war");
    archive(&war, &[("index.html", "old"), ("WEB-INF/classes/App.class", "class1"), ("removed.txt", "delete")]);
    let base = tmp.path().join("cache");
    fs::create_dir_all(&base).unwrap();
    fs::write(base.join("artifact-path.txt"), war.to_string_lossy().as_bytes()).unwrap();
    let mut c = config();
    let dest = deployment(tmp.path(), &base, &c, false).unwrap();
    archive(&war, &[("index.html", "new"), ("WEB-INF/classes/App.class", "class2")]);
    deployment(tmp.path(), &base, &c, true).unwrap();
    assert_eq!(fs::read_to_string(dest.join("index.html")).unwrap(), "new");
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/classes/App.class")).unwrap(), "class1");
    assert!(!dest.join("removed.txt").exists());
    deployment(tmp.path(), &base, &c, false).unwrap();
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/classes/App.class")).unwrap(), "class2");
    c.extras.params.insert("deployment".into(), "war".into());
    c.extras.params.insert("deploymentPath".into(), "web app.war".into());
    assert_eq!(deployment(tmp.path(), &base, &c, false).unwrap(), dunce::canonicalize(&war).unwrap());
    fs::create_dir_all(tmp.path().join("WebContent")).unwrap();
    c.extras.params.insert("deployment".into(), "directory".into());
    c.extras.params.insert("deploymentPath".into(), "WebContent".into());
    assert!(deployment(tmp.path(), &base, &c, false).unwrap().ends_with("WebContent"));
}
#[test]
fn cached_sync_respects_packaging_and_deletions_before_the_first_update() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = root.join("base");
    let out = root.join("cache/classes");
    let web = root.join("src/main/webapp");
    for dir in [&base, &out, &web] {
        fs::create_dir_all(dir).unwrap();
    }
    let jsp = web.join("gone.jsp");
    fs::write(&jsp, "gone").unwrap();
    let war = root.join("demo.war");
    archive(&war, &[("gone.jsp", "gone"), ("WEB-INF/web.xml", "generated"), ("WEB-INF/lib/a.jar", "a")]);
    let dep = root.join("a.jar");
    fs::write(&dep, "a").unwrap();
    let other = root.join("b.jar");
    fs::write(&other, "b").unwrap();
    fs::write(base.join("artifact-path.txt"), war.to_string_lossy().as_bytes()).unwrap();
    let dest = deployment(root, &base, &config(), false).unwrap();
    fs::remove_file(jsp).unwrap();
    let sync = |paths: &[PathBuf]| sync_outputs(&base, root, paths, Some(&out), false).unwrap();
    assert!(sync(&[out.clone(), dep.clone()]));
    assert!(!dest.join("gone.jsp").exists());
    assert!(dest.join("WEB-INF/web.xml").is_file());
    assert!(!sync(std::slice::from_ref(&out)));
    assert!(!sync(&[out.clone(), dep.clone(), other]));
    fs::write(root.join("pom.xml"), "<project><plugin><artifactId>maven-war-plugin</artifactId><configuration><webResources><resource><directory>raw</directory><targetPath>WEB-INF</targetPath><filtering>true</filtering></resource></webResources></configuration></plugin></project>").unwrap();
    fs::create_dir(root.join("raw")).unwrap();
    fs::write(root.join("raw/web.xml"), "${project.version}").unwrap();
    deployment(root, &base, &config(), false).unwrap();
    assert!(!sync(&[out.clone(), dep]));
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/web.xml")).unwrap(), "generated");
}

#[test]
fn updates_the_exploded_deployment_from_module_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (base, module) = (root.join("base"), root.join("web"));
    let (dest, out, dep) = (base.join("deployment"), module.join("target/classes"), root.join("core/target/classes"));
    let webapp = module.join("src/main/webapp");
    for dir in [dest.join("WEB-INF/classes/a"), out.join("a"), webapp.clone(), dep.clone()] {
        fs::create_dir_all(dir).unwrap();
    }
    for (path, text) in [
        (dest.join("WEB-INF/classes/a/Same.class"), "same"),
        (dest.join("WEB-INF/classes/a/App.class"), "old"),
        (dest.join("index.jsp"), "old"),
        (out.join("a/Same.class"), "same"),
        (out.join("a/App.class"), "new"),
        (out.join("app.properties"), "new"),
        (webapp.join("index.jsp"), "new"),
    ] {
        fs::write(path, text).unwrap();
    }
    let paths = [out.clone(), dep.clone(), root.join("lib.jar")];
    // Not deployed from the artifact yet.
    assert!(!sync_outputs(&base, &module, &paths, None, false).unwrap());
    fs::write(base.join("artifact-path.txt"), "web.war").unwrap();
    let same = || fs::metadata(dest.join("WEB-INF/classes/a/Same.class")).unwrap().modified().unwrap();
    let before = same();

    assert!(sync_outputs(&base, &module, &paths, None, true).unwrap());
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/classes/a/App.class")).unwrap(), "old");
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/classes/app.properties")).unwrap(), "new");
    assert_eq!(fs::read_to_string(dest.join("index.jsp")).unwrap(), "new");

    assert!(sync_outputs(&base, &module, &paths, None, false).unwrap());
    assert_eq!(fs::read_to_string(dest.join("WEB-INF/classes/a/App.class")).unwrap(), "new");
    assert_eq!(same(), before);

    fs::remove_file(out.join("app.properties")).unwrap();
    assert!(sync_outputs(&base, &module, &paths, None, false).unwrap());
    assert!(!dest.join("WEB-INF/classes/app.properties").exists());
    assert!(dest.join("WEB-INF/classes/a/Same.class").exists());

    // A dependency module compiled since: its archive in WEB-INF/lib is stale.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::File::create(dep.join("Core.class")).unwrap().set_modified(later).unwrap();
    assert!(!sync_outputs(&base, &module, &paths, None, false).unwrap());
}
#[test]
fn web_sources_follow_the_war_plugin_and_gradle_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let module = tmp.path();
    let rel = |sources: Vec<(PathBuf, PathBuf)>| -> Vec<(String, String)> {
        sources
            .into_iter()
            .map(|(d, t)| {
                let d = d.strip_prefix(module).unwrap().to_string_lossy().replace('\\', "/");
                (d, t.to_string_lossy().into_owned())
            })
            .collect()
    };
    assert_eq!(rel(web_sources(module)), [("src/main/webapp".to_owned(), String::new())]);

    // An Eclipse-style layout: the JSPs come in through webResources.
    fs::write(
        module.join("pom.xml"),
        r#"<project><build><plugins>
              <plugin><artifactId>maven-compiler-plugin</artifactId></plugin>
              <plugin>
                <groupId>org.apache.maven.plugins</groupId>
                <artifactId>maven-war-plugin</artifactId>
                <configuration>
                  <warSourceDirectory>${basedir}/web</warSourceDirectory>
                  <webResources>
                    <resource><directory>WebContent</directory><includes><include>**/*</include></includes></resource>
                    <resource><directory>extra</directory><targetPath>static</targetPath></resource>
                  </webResources>
                </configuration>
              </plugin>
            </plugins></build></project>"#,
    )
    .unwrap();
    assert_eq!(
        rel(web_sources(module)),
        [
            ("web".to_owned(), String::new()),
            ("WebContent".to_owned(), String::new()),
            ("extra".to_owned(), "static".to_owned())
        ]
    );

    fs::remove_file(module.join("pom.xml")).unwrap();
    fs::write(
        module.join("build.gradle"),
        "plugins { id 'war' }\n// webAppDirName = 'old'\nwebAppDirName = 'WebContent'\n",
    )
    .unwrap();
    assert_eq!(rel(web_sources(module)), [("WebContent".to_owned(), String::new())]);
}

#[test]
fn updates_web_resources_outside_src_main_webapp() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (base, module) = (root.join("base"), root.join("web"));
    let (dest, out) = (base.join("deployment"), module.join("target/classes"));
    for dir in [dest.join("WEB-INF/classes"), out.clone(), module.join("WebContent/jsp")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        module.join("pom.xml"),
        "<project><plugin><artifactId>maven-war-plugin</artifactId><configuration><webResources>\
             <resource><directory>WebContent</directory></resource></webResources></configuration></plugin></project>",
    )
    .unwrap();
    fs::write(dest.join("index.jsp"), "old").unwrap();
    fs::write(module.join("WebContent/jsp/list.jsp"), "new").unwrap();
    fs::write(base.join("artifact-path.txt"), "web.war").unwrap();

    assert!(sync_outputs(&base, &module, std::slice::from_ref(&out), None, true).unwrap());
    assert_eq!(fs::read_to_string(dest.join("jsp/list.jsp")).unwrap(), "new");
    // Files the WAR brought that no source here maps to stay.
    assert_eq!(fs::read_to_string(dest.join("index.jsp")).unwrap(), "old");
}

#[test]
fn deployment_errors_identify_the_checked_path() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    fs::create_dir_all(&base).unwrap();
    for path in ["missing.war", r"C:\工作\timesheet\target\timesheet.war", r"\\server\share\timesheet.war"] {
        fs::write(base.join("artifact-path.txt"), format!("{path}\r\n")).unwrap();
        let error = deployment(tmp.path(), &base, &config(), false).unwrap_err().to_string();
        assert!(error.contains(path), "{error}");
    }
    for kind in ["war", "directory"] {
        let mut c = config();
        c.extras.params.insert("deployment".into(), kind.into());
        c.extras.params.insert("deploymentPath".into(), "missing".into());
        let error = deployment(tmp.path(), &base, &c, false).unwrap_err().to_string();
        assert!(error.contains(&tmp.path().join("missing").display().to_string()), "{error}");
        c.extras.params.insert("deploymentPath".into(), "cache".into());
        if kind == "war" {
            assert!(deployment(tmp.path(), &base, &c, false).unwrap_err().to_string().contains("cache"));
        }
    }
}
#[test]
fn reuses_a_built_war_when_no_build_ran() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("web");
    fs::create_dir_all(module.join("target")).unwrap();
    let war = module.join("target/app.war");
    archive(&war, &[("index.html", "built")]);
    let base = root.join("cache");
    fs::create_dir_all(&base).unwrap();
    let mut c = config();
    c.cwd = Some(ide_core::IpcPath(PathBuf::from("web")));
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    // No artifact-path.txt / artifact-id.txt: it was never built through Tomcat.
    let dest = deployment(root, &base, &c, false).unwrap();
    assert_eq!(fs::read_to_string(dest.join("index.html")).unwrap(), "built");
}

#[test]
fn reports_a_missing_artifact_when_nothing_was_built() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    fs::create_dir_all(&base).unwrap();
    let error = deployment(tmp.path(), &base, &config(), false).unwrap_err().to_string();
    assert!(error.contains("No built WAR artifact found"), "{error}");
}

#[test]
fn skips_the_build_when_the_built_war_is_current() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("web");
    fs::create_dir_all(module.join("src/main/java")).unwrap();
    fs::create_dir_all(module.join("target")).unwrap();
    fs::write(module.join("pom.xml"), "<project/>").unwrap();
    let source = module.join("src/main/java/App.java");
    fs::write(&source, "class App {}").unwrap();
    let war = module.join("target/app.war");
    archive(&war, &[("index.html", "built")]);
    let base = root.join("cache");
    fs::create_dir_all(&base).unwrap();
    let mut c = config();
    c.cwd = Some(ide_core::IpcPath(PathBuf::from("web")));
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    // The WAR was packed after the source was written.
    assert!(artifact_is_current(root, &base, &c, &[]));
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&source, "class App { int changed; }").unwrap();
    assert!(!artifact_is_current(root, &base, &c, &[]));
}

#[test]
fn deploys_the_matching_war_when_maven_reports_a_jar_after_packaging() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = root.join("cache");
    fs::create_dir(&base).unwrap();
    let mut c = config();
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    fs::write(base.join("artifact-id.txt"), "maven:web/pom.xml").unwrap();
    let probe = base.join("artifact-project.txt");
    fs::write(&probe, "test:web:war:1").unwrap();
    let war = root.join("web/custom output/web-1.war");
    archive(&war, &[("index.html", "web")]);
    let jar = war.with_extension("jar");
    fs::write(&jar, "").unwrap();
    fs::write(base.join("artifact-path.txt"), jar.to_string_lossy().as_bytes()).unwrap();
    archive(&root.join("web/target/other.war"), &[("index.html", "unrelated")]);

    let dest = deployment(root, &base, &c, false).unwrap();
    assert_eq!(fs::read_to_string(dest.join("index.html")).unwrap(), "web");
    assert!(artifact_is_current(root, &base, &c, &[]));

    // A new build that didn't produce this WAR must not deploy the previous one.
    let later = fs::metadata(&war).unwrap().modified().unwrap() + std::time::Duration::from_secs(5);
    fs::OpenOptions::new().write(true).open(&probe).unwrap().set_modified(later).unwrap();
    assert!(!artifact_is_current(root, &base, &c, &[]));
    assert!(deployment(root, &base, &c, false).is_err());
}

#[test]
fn an_invalid_recorded_artifact_requires_a_build_even_if_another_war_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let target = root.join("web/target");
    fs::create_dir_all(&target).unwrap();
    let war = target.join("app.war");
    archive(&war, &[("index.html", "built")]);
    let jar = target.join("app.jar");
    fs::write(&jar, "").unwrap();
    let base = root.join("cache");
    fs::create_dir(&base).unwrap();
    let mut c = config();
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    fs::write(base.join("artifact-id.txt"), "maven:web/pom.xml").unwrap();
    for path in [jar, target.join("missing.war")] {
        fs::write(base.join("artifact-path.txt"), path.to_str().unwrap()).unwrap();
        assert!(!artifact_is_current(root, &base, &c, &[]));
    }
    fs::write(base.join("artifact-path.txt"), war.to_str().unwrap()).unwrap();
    assert!(artifact_is_current(root, &base, &c, &[]));
}

#[test]
fn up_to_date_check_follows_the_selected_artifact_when_cwd_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("web");
    fs::create_dir_all(module.join("src/main/resources")).unwrap();
    fs::create_dir_all(module.join("target")).unwrap();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    fs::write(module.join("pom.xml"), "<project/>").unwrap();
    let source = module.join("src/main/resources/applicationContext.xml");
    fs::write(&source, "<beans/>").unwrap();
    let war = module.join("target/app.war");
    archive(&war, &[("WEB-INF/web.xml", "<web-app/>")]);
    let base = root.join("cache");
    fs::create_dir_all(&base).unwrap();
    // A previous IDE build recorded its archive, as `ide_build::web::build` leaves behind.
    fs::write(base.join("artifact-id.txt"), "maven:web/pom.xml").unwrap();
    fs::write(base.join("artifact-path.txt"), war.to_string_lossy().as_bytes()).unwrap();
    // Older configs may not carry the artifact's module as `cwd` (the UI sets it today).
    let mut c = config();
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    assert!(artifact_is_current(root, &base, &c, &[]));
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&source, "<beans><edited/></beans>").unwrap();
    assert!(!artifact_is_current(root, &base, &c, &[]));
}

#[test]
fn up_to_date_check_watches_web_resources_outside_src() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("web");
    fs::create_dir_all(module.join("src/main/java")).unwrap();
    fs::create_dir_all(module.join("target")).unwrap();
    fs::create_dir_all(module.join("WebContent/WEB-INF")).unwrap();
    fs::write(
        module.join("pom.xml"),
        "<project><plugin><artifactId>maven-war-plugin</artifactId><configuration><webResources>\
             <resource><directory>WebContent</directory></resource></webResources></configuration></plugin></project>",
    )
    .unwrap();
    fs::write(module.join("src/main/java/App.java"), "class App {}").unwrap();
    let web_xml = module.join("WebContent/WEB-INF/web.xml");
    fs::write(&web_xml, "<web-app/>").unwrap();
    let war = module.join("target/app.war");
    archive(&war, &[("WEB-INF/web.xml", "<web-app/>"), ("index.html", "built")]);
    let base = root.join("cache");
    fs::create_dir_all(&base).unwrap();
    let mut c = config();
    c.cwd = Some(ide_core::IpcPath(PathBuf::from("web")));
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    assert!(artifact_is_current(root, &base, &c, &[]));
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&web_xml, "<web-app><edited/></web-app>").unwrap();
    assert!(!artifact_is_current(root, &base, &c, &[]));
}

#[test]
fn up_to_date_check_watches_the_modules_the_war_depends_on() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let web = root.join("web");
    let dao = root.join("dao");
    fs::create_dir_all(web.join("src/main/java")).unwrap();
    fs::create_dir_all(web.join("target")).unwrap();
    fs::create_dir_all(dao.join("src/main/resources/mapper")).unwrap();
    fs::write(web.join("pom.xml"), "<project/>").unwrap();
    fs::write(dao.join("pom.xml"), "<project/>").unwrap();
    fs::write(web.join("src/main/java/App.java"), "class App {}").unwrap();
    let mapper = dao.join("src/main/resources/mapper/UserMapper.xml");
    fs::write(&mapper, "<mapper/>").unwrap();
    archive(&web.join("target/app.war"), &[("WEB-INF/web.xml", "<web-app/>")]);
    let base = root.join("cache");
    fs::create_dir_all(&base).unwrap();
    let mut c = config();
    c.cwd = Some(ide_core::IpcPath(PathBuf::from("web")));
    c.extras.params.insert("artifact".into(), "maven:web/pom.xml".into());
    let modules = [PathBuf::from(""), PathBuf::from("web"), PathBuf::from("dao")];
    assert!(artifact_is_current(root, &base, &c, &modules));
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&mapper, "<mapper><select/></mapper>").unwrap();
    assert!(!artifact_is_current(root, &base, &c, &modules), "a dependency module's XML changed");
    assert!(artifact_is_current(root, &base, &c, &[]), "without the build's modules only the WAR module counts");
}

#[test]
fn artifact_module_prefers_cwd_then_selected_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module_of = |cwd: Option<&str>, artifact: Option<&str>| {
        let mut c = config();
        c.cwd = cwd.map(|d| ide_core::IpcPath(PathBuf::from(d)));
        if let Some(id) = artifact {
            c.extras.params.insert("artifact".into(), id.into());
        }
        artifact_module_dir(root, &c)
    };
    // The UI keeps `cwd` on the artifact's module; it wins over a stale selection.
    assert_eq!(module_of(Some("web"), Some("maven:other/pom.xml")), root.join("web"));
    assert_eq!(module_of(None, Some("maven:web/pom.xml")), root.join("web"));
    assert_eq!(module_of(None, Some("maven:pom.xml")), root);
    assert_eq!(module_of(None, Some("gradle::web")), root.join("web"));
    assert_eq!(module_of(None, Some("gradle::")), root);
    assert_eq!(module_of(None, Some("gradle:[\"sub\",\":web\"]")), root.join("sub/web"));
    assert_eq!(module_of(None, Some("other:whatever")), root);
    assert_eq!(module_of(None, None), root);
    assert_eq!(module_of(Some("web"), None), root.join("web"));
}

#[test]
fn prepares_isolated_base_and_jdwp_only_for_run() {
    let tmp = tempfile::tempdir().unwrap();
    check_prepared_paths(tmp.path());
}
/// `CATALINA_OPTS` of a prepared Tomcat configuration (`debug` or run) with the given user options.
fn prepared_opts(debug: bool, vm_options: &str, catalina_opts: Option<&str>) -> String {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("home");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::create_dir_all(root.join("WebRoot")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    let server = "<Server port='8005'><Service><Connector port='8080'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "home"),
        ("deployment", "directory"),
        ("deploymentPath", "WebRoot"),
        ("contextPath", "/app"),
        ("tomcatDebug", if debug { "true" } else { "false" }),
        ("vmOptions", vm_options),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    if let Some(opts) = catalina_opts {
        c.env.insert("CATALINA_OPTS".into(), opts.into());
    }
    prepare(root, &root.join("cache"), &mut c).unwrap();
    c.env["CATALINA_OPTS"].clone()
}
#[test]
fn starts_the_attach_listener_right_before_the_debug_agent() {
    let opts = prepared_opts(true, "-Xmx256m", None);
    assert_eq!(opts.contains(" -XX:+StartAttachListener -agentlib:jdwp=transport=dt_socket"), !cfg!(windows), "{opts}");
    assert!(!prepared_opts(false, "-Xmx256m", None).contains("StartAttachListener"));
}
#[test]
fn no_attach_listener_for_windows() {
    assert!(wants_attach_listener(" -Xmx256m", false));
    assert!(!wants_attach_listener(" -Xmx256m", true));
    assert!(!wants_attach_listener(" -XX:+DisableAttachMechanism", false));
}
#[test]
fn keeps_user_attach_opt_out() {
    for vm in ["-XX:+DisableAttachMechanism", "-XX:+StartAttachListener", "-XX:-StartAttachListener"] {
        let opts = prepared_opts(true, vm, None);
        assert_eq!(opts.matches("StartAttachListener").count(), vm.matches("StartAttachListener").count(), "{opts}");
        assert!(opts.contains("-agentlib:jdwp="), "{opts}");
    }
    let opts = prepared_opts(true, "", Some("-XX:+DisableAttachMechanism"));
    assert!(!opts.contains("StartAttachListener"), "{opts}");
    assert!(opts.contains("-agentlib:jdwp="), "{opts}");
}
#[cfg(windows)]
#[test]
fn prepares_plain_windows_paths_from_verbatim_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = PathBuf::from(format!(r"\\?\{}", dunce::canonicalize(tmp.path()).unwrap().display()));
    check_prepared_paths(&root);
}
#[test]
fn requires_existing_optional_connectors_and_keeps_http_separate_from_tls() {
    let xml = "<Server><Connector port='8443' SSLEnabled='true'/><Connector port='9443' SSLEnabled='true'/><Connector port='8080'/></Server>";
    assert_eq!(read_server_xml_ports(xml), (Some(8080), Some(8443), None, None));
    let patched = patch_server_xml_with_ports(
        xml,
        TomcatPorts { http: 18080, https: Some(18443), shutdown: 18005, ajp: None },
        "secret",
    )
    .unwrap();
    assert!(patched.contains("port=\"18080\""));
    assert!(patched.contains("port=\"18443\""));
    let plain = "<Server><Connector port='8080'/></Server>";
    for (https, ajp, label) in [(Some(8443), None, "HTTPS"), (None, Some(8009), "AJP")] {
        let error =
            patch_server_xml_with_ports(plain, TomcatPorts { http: 8080, https, ajp, shutdown: 8005 }, "secret")
                .unwrap_err();
        assert!(error.to_string().contains(label));
    }
}

fn check_prepared_paths(root: &Path) {
    let home = root.join("Tomcat Home");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::create_dir_all(root.join("WebRoot")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    let server = "<Server port='8005'><Service><Connector port='8080'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "Tomcat Home"),
        ("deployment", "directory"),
        ("deploymentPath", "WebRoot"),
        ("contextPath", "/app"),
        ("tomcatDebug", "true"),
        ("vmOptions", "-Xmx256m"),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    c.env.insert("JAVA_HOME".into(), "/jdk with spaces".into());
    let cache = root.join("cache");
    prepare(root, &cache, &mut c).unwrap();
    assert_eq!(fs::read_to_string(home.join("conf/server.xml")).unwrap(), server);
    let base = PathBuf::from(&c.env["CATALINA_BASE"]);
    let context = base.join("conf/Catalina/localhost/app.xml");
    let doc = dunce::canonicalize(root.join("WebRoot")).unwrap();
    assert_eq!(fs::read_to_string(&context).unwrap(), context_xml(&doc, false));
    assert_eq!(c.env["CATALINA_HOME"], dunce::canonicalize(&home).unwrap().to_string_lossy());
    assert_eq!(base, dunce::canonicalize(base_dir(&cache, &c.id)).unwrap());
    assert!(c.env["CATALINA_OPTS"].contains("suspend=n,address=127.0.0.1:0"));
    assert_eq!(c.env["CATALINA_OPTS"].contains(" -XX:+StartAttachListener -agentlib:jdwp="), !cfg!(windows));
    assert!(c.env["CATALINA_OPTS"].contains("-Xmx256m"));
    assert!(!c.env.get("JAVA_OPTS").is_some_and(|s| s.contains("jdwp")));
    assert_eq!(c.env["JRE_HOME"], "/jdk with spaces");
    let stop = c.extras.stop_command.as_ref().unwrap();
    assert!(stop.contains("stop"));
    let script = if cfg!(windows) { "catalina.bat" } else { "catalina.sh" };
    assert!(stop.contains(script));

    fs::create_dir_all(root.join("JDK Home")).unwrap();
    c.extras.params.insert("jre".into(), "JDK Home".into());
    prepare(root, &cache, &mut c).unwrap();
    let jre = dunce::canonicalize(root.join("JDK Home")).unwrap();
    for key in ["JAVA_HOME", "JRE_HOME"] {
        assert_eq!(c.env[key], jre.to_string_lossy());
    }
    assert!(!c.command.contains(r"\\?\"));
    assert!(c.args.iter().all(|arg| !arg.contains(r"\\?\")));
    assert!(!c.extras.stop_command.as_ref().unwrap().contains(r"\\?\"));
    assert!(c.env.values().all(|value| !value.contains(r"\\?\")));
    assert!(!fs::read_to_string(context).unwrap().contains(r"\\?\"));
    // Serialized library lists use semicolons, including Windows drive letters.
    c.env.remove("CATALINA_OPTS");
    c.extras.params.insert("tomcatLibraries".into(), r"C:\Tomcat\lib\servlet-api.jar;D:\extra lib\extra.jar".into());
    c.extras.params.insert("startupEnvDebug".into(), "EMPTY=\nJAVA_OPTS=-Dmode=debug".into());
    prepare(root, &cache, &mut c).unwrap();
    let separator = if cfg!(windows) { ";" } else { ":" };
    assert_eq!(c.env["CLASSPATH"], [r"C:\Tomcat\lib\servlet-api.jar", r"D:\extra lib\extra.jar"].join(separator));
    assert_eq!(c.env["EMPTY"], "");
    assert_eq!(c.env["JAVA_OPTS"], "-Dmode=debug");
    assert_eq!(c.env["CATALINA_OPTS"].matches("-agentlib:jdwp").count(), 1);
}

#[test]
fn supports_idea_custom_base_ports_context_descriptor_and_instance_webapps() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("Tomcat Home");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::create_dir_all(home.join("webapps/manager")).unwrap();
    fs::write(home.join("webapps/manager/index.html"), "manager").unwrap();
    fs::create_dir_all(root.join("WebRoot")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    fs::write(home.join("lib/jsp-api.jar"), "").unwrap();
    fs::write(home.join("lib/servlet-api.jar"), "").unwrap();
    let validated = validate_home(&home).unwrap();
    assert_eq!(validated.libraries.len(), 2);
    assert!(validated.libraries[0].ends_with("jsp-api.jar"));
    assert!(validated.libraries[1].ends_with("servlet-api.jar"));
    let server = "<Server port='8005'><Service><Connector port='8080' protocol='HTTP/1.1'/><Connector port='8443' protocol='HTTP/1.1' SSLEnabled='true'/><Connector port='8009' protocol='AJP/1.3'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    fs::write(
        root.join("custom-context.xml"),
        "<Context privileged=\"true\"><Parameter name=\"env\" value=\"dev\"/></Context>",
    )
    .unwrap();

    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "Tomcat Home"),
        ("tomcatBase", "custom-base"),
        ("deployment", "directory"),
        ("deploymentPath", "WebRoot"),
        ("contextPath", "/app"),
        ("contextDescriptor", "custom-context.xml"),
        ("httpPort", "18080"),
        ("httpsPort", "18443"),
        ("ajpPort", "18009"),
        ("shutdownPort", "18005"),
        ("jmxPort", "11099"),
        ("deployTomcatApps", "true"),
        ("preserveSessions", "false"),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    let source = root.join("custom-base");
    copy_tree(&home.join("conf"), &source.join("conf")).unwrap();
    copy_tree(&home.join("webapps"), &source.join("webapps")).unwrap();
    let cache = root.join("cache");
    prepare(root, &cache, &mut c).unwrap();

    let base = PathBuf::from(&c.env["CATALINA_BASE"]);
    assert_eq!(base, dunce::canonicalize(base_dir(&cache, &c.id)).unwrap());
    let patched_server = fs::read_to_string(base.join("conf/server.xml")).unwrap();
    assert!(patched_server.contains("port=\"18005\""));
    assert!(patched_server.contains("port=\"18080\""));
    assert!(patched_server.contains("redirectPort=\"18443\""));
    assert!(patched_server.contains("port=\"18443\""));
    assert!(patched_server.contains("port=\"18009\""));
    assert!(base.join("webapps/manager/index.html").is_file());
    let ctx_xml = fs::read_to_string(base.join("conf/Catalina/localhost/app.xml")).unwrap();
    assert!(ctx_xml.contains("privileged=\"true\""));
    assert!(ctx_xml.contains("<Parameter name=\"env\" value=\"dev\"/>"));
    assert!(c.env["CATALINA_OPTS"].contains("-Dcom.sun.management.jmxremote.port=11099"));
}

fn tree_hash(root: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    fn hash(dir: &Path, state: &mut std::hash::DefaultHasher) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(Result::unwrap).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            entry.file_name().hash(state);
            let directory = entry.file_type().unwrap().is_dir();
            directory.hash(state);
            if directory {
                hash(&entry.path(), state);
            } else {
                fs::read(entry.path()).unwrap().hash(state);
            }
        }
    }
    let mut state = std::hash::DefaultHasher::new();
    hash(root, &mut state);
    state.finish()
}

#[test]
fn recreates_owned_runtime_from_read_only_sources_with_optional_instance_apps() {
    for custom in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        check_prepared_paths(root);
        let home = root.join("Tomcat Home");
        let source = if custom { root.join("custom-base") } else { home.clone() };
        if custom {
            copy_tree(&home.join("conf"), &source.join("conf")).unwrap();
        }
        for host in ["localhost", "other-host"] {
            let descriptors = source.join("conf/Catalina").join(host);
            fs::create_dir_all(&descriptors).unwrap();
            fs::write(descriptors.join("existing.xml"), "<Context reloadable='false'/>").unwrap();
        }
        fs::create_dir_all(source.join("webapps/instance-app")).unwrap();
        fs::write(source.join("webapps/instance-app/index.html"), "instance").unwrap();
        fs::write(source.join("conf/source.properties"), "from=source").unwrap();
        // The configured base, rather than HOME, supplies configuration and applications.
        if custom {
            fs::create_dir_all(home.join("webapps/home-only")).unwrap();
            fs::write(home.join("webapps/home-only/index.html"), "home").unwrap();
            fs::write(
                source.join("conf/server.xml"),
                fs::read_to_string(home.join("conf/server.xml"))
                    .unwrap()
                    .replace("<Server ", "<Server source='custom' "),
            )
            .unwrap();
        }
        let before_home = tree_hash(&home);
        let before_source = tree_hash(&source);
        let cache = root.join("cache");
        let mut c = config();
        c.extras.params.insert("tomcatHome".into(), "Tomcat Home".into());
        if custom {
            c.extras.params.insert("tomcatBase".into(), "custom-base".into());
        }
        c.extras.params.insert("artifact".into(), "maven:pom.xml".into());
        let base = effective_base_dir(root, &cache, &c).unwrap();
        fs::create_dir_all(&base).unwrap();
        let war = root.join("app.war");
        archive(&war, &[("WEB-INF/web.xml", "<web-app/>"), ("index.html", "app")]);
        fs::write(base.join("artifact-path.txt"), war.to_string_lossy().as_bytes()).unwrap();
        fs::write(base.join("artifact-id.txt"), "maven:pom.xml").unwrap();
        c.extras.params.insert("contextPath".into(), "/app".into());
        c.extras.params.insert("httpPort".into(), "18080".into());
        c.extras
            .params
            .insert("startupEnvRun".into(), format!("CATALINA_BASE={}\nCATALINA_HOME=wrong", source.display()));
        for deploy in [true, false, true] {
            fs::create_dir_all(base.join("work")).unwrap();
            fs::write(base.join("work/stale"), "old runtime").unwrap();
            c.extras.params.insert("deployTomcatApps".into(), deploy.to_string());
            prepare(root, &cache, &mut c).unwrap();
            assert_eq!(PathBuf::from(&c.env["CATALINA_BASE"]), base);
            assert_eq!(PathBuf::from(&c.env["CATALINA_HOME"]), dunce::canonicalize(&home).unwrap());
            assert!(!base.join("work/stale").exists());
            for dir in ["logs", "temp", "work"] {
                assert!(base.join(dir).is_dir());
            }
            assert_eq!(fs::read_to_string(base.join("conf/source.properties")).unwrap(), "from=source");
            let server = fs::read_to_string(base.join("conf/server.xml")).unwrap();
            assert!(server.contains("port=\"18080\""));
            assert_eq!(server.contains("source=\"custom\""), custom);
            assert_eq!(base.join("webapps/instance-app/index.html").exists(), deploy);
            assert!(!base.join("webapps/home-only").exists());
            for host in ["localhost", "other-host"] {
                let descriptor = base.join("conf/Catalina").join(host).join("existing.xml");
                assert_eq!(descriptor.exists(), deploy);
                if deploy {
                    assert_eq!(
                        fs::read(descriptor).unwrap(),
                        fs::read(source.join("conf/Catalina").join(host).join("existing.xml")).unwrap()
                    );
                }
            }
            assert!(base.join("conf/Catalina/localhost/app.xml").is_file());
            assert!(base.join("deployment/WEB-INF/web.xml").is_file());
            assert!(base.join("synced-files.json").is_file());
            let synced = base.join("deployment/WEB-INF/classes/Added.class");
            fs::create_dir_all(synced.parent().unwrap()).unwrap();
            fs::write(&synced, b"new bytecode").unwrap();
            update(root, &cache, &c, "reloadSynced").unwrap();
            assert_eq!(fs::read(&synced).unwrap(), b"new bytecode");
            update(root, &cache, &c, "redeploy").unwrap();
            assert_eq!(tree_hash(&home), before_home);
            assert_eq!(tree_hash(&source), before_source);
        }
    }
}

#[test]
fn rejects_runtime_overlapping_either_source_before_any_write() {
    let tmp = tempfile::tempdir().unwrap();
    check_prepared_paths(tmp.path());
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let cache = root.join("cache");
    let mut c = config();
    c.extras.params.insert("tomcatHome".into(), "Tomcat Home".into());
    let base = base_dir(&cache, &c.id);
    for source in [base.clone(), base.join("nested"), cache.clone()] {
        for key in ["tomcatHome", "tomcatBase"] {
            let mut c = c.clone();
            c.extras.params.insert(key.into(), source.to_string_lossy().into_owned());
            let before = tree_hash(&root);
            assert!(effective_base_dir(&root, &cache, &c).unwrap_err().to_string().contains("must not overlap"));
            assert!(prepare(&root, &cache, &mut c).is_err());
            assert!(update(&root, &cache, &c, "redeploy").is_err());
            assert_eq!(tree_hash(&root), before);
        }
    }
}

#[cfg(unix)]
#[test]
fn rejects_runtime_overlaps_through_symlink_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    check_prepared_paths(tmp.path());
    let root = tmp.path();
    let home = root.join("Tomcat Home");
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&home, &alias).unwrap();
    let mut c = config();
    c.extras.params.insert("tomcatHome".into(), "Tomcat Home".into());
    let before = tree_hash(&home);
    assert!(effective_base_dir(root, &alias.join("missing-cache"), &c).is_err());
    assert!(prepare(root, &alias.join("missing-cache"), &mut c).is_err());
    let cache = root.join("cache");
    let base = base_dir(&cache, &c.id);
    fs::remove_dir_all(&base).unwrap();
    std::os::unix::fs::symlink(&home, &base).unwrap();
    assert!(effective_base_dir(root, &cache, &c).is_err());
    assert!(prepare(root, &cache, &mut c).is_err());
    assert!(update(root, &cache, &c, "resources").is_err());
    assert_eq!(tree_hash(&home), before);
    fs::remove_file(&base).unwrap();
    fs::create_dir_all(&base).unwrap();
    let source_alias = root.join("base-alias");
    std::os::unix::fs::symlink(&base, &source_alias).unwrap();
    c.extras.params.insert("tomcatBase".into(), source_alias.to_string_lossy().into_owned());
    assert!(effective_base_dir(root, &cache, &c).is_err());
}

#[test]
fn imports_idea_app_servers_detects_tomee_reads_server_xml_ports_and_patches_catalina_properties() {
    let idea_xml = r#"<application>
  <component name="AppserversManager">
    <ServerDK NAME="Tomcat 9.0.78">
      <option name="SOURCE_INTEGRATION_NAME" value="Tomcat Server" />
      <DATA>
        <option name="CATALINA_HOME" value="$USER_HOME$/Documents/tomcat/apache-tomcat-9.0.82" />
        <option name="CATALINA_BASE" value="" />
      </DATA>
    </ServerDK>
    <ServerDK NAME="Tomcat10">
      <option name="SOURCE_INTEGRATION_NAME" value="Tomcat Server" />
      <DATA>
        <option name="CATALINA_HOME" value="$USER_HOME$/Documents/tomcat/apache-tomcat-10.1.57" />
        <option name="CATALINA_BASE" value="$USER_HOME$/Documents/tomcat/base-10" />
      </DATA>
    </ServerDK>
    <LibraryTable>
      <library name="Tomcat10">
        <CLASSES>
          <root url="jar://$USER_HOME$/Documents/tomcat/apache-tomcat-10.1.57/lib/jsp-api.jar!/" />
          <root url="jar://$USER_HOME$/Documents/tomcat/apache-tomcat-10.1.57/lib/servlet-api.jar!/" />
        </CLASSES>
      </library>
    </LibraryTable>
  </component>
</application>"#;
    let parsed = parse_idea_app_servers(idea_xml, Path::new("/Users/demo"));
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "Tomcat 9.0.78");
    assert_eq!(parsed[0].home, PathBuf::from("/Users/demo/Documents/tomcat/apache-tomcat-9.0.82"));
    assert_eq!(parsed[0].base, None);
    assert_eq!(parsed[1].name, "Tomcat10");
    assert_eq!(parsed[1].home, PathBuf::from("/Users/demo/Documents/tomcat/apache-tomcat-10.1.57"));
    assert_eq!(parsed[1].base, Some(PathBuf::from("/Users/demo/Documents/tomcat/base-10")));
    assert_eq!(
        parsed[1].libraries,
        vec![
            "/Users/demo/Documents/tomcat/apache-tomcat-10.1.57/lib/jsp-api.jar",
            "/Users/demo/Documents/tomcat/apache-tomcat-10.1.57/lib/servlet-api.jar",
        ]
    );

    let server_xml = "<Server port='8005'><Service><Connector port='8080' protocol='HTTP/1.1'/><Connector port='8443' SSLEnabled='true'/><Connector port='8009' protocol='AJP/1.3'/></Service></Server>";
    assert_eq!(read_server_xml_ports(server_xml), (Some(8080), Some(8443), Some(8009), Some(8005)));

    let patched_props = patch_catalina_properties(
        "package.access=sun.\ncommon.loader=\"${catalina.base}/lib\",\"${catalina.home}/lib/*.jar\"\n",
        &["/opt/extra/driver.jar".into()],
    );
    assert!(
        patched_props.contains(
            "common.loader=\"${catalina.base}/lib\",\"${catalina.home}/lib/*.jar\",\"/opt/extra/driver.jar\""
        )
    );

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("tomee");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat (TomEE)/9.0.82\n")],
    );
    fs::write(home.join("lib/tomee-catalina-9.1.2.jar"), "").unwrap();
    fs::write(home.join("conf/server.xml"), server_xml).unwrap();
    let info = validate_home(&home).unwrap();
    assert!(info.tomee);
    assert_eq!(info.http_port, Some(8080));
    assert_eq!(info.https_port, Some(8443));
    assert_eq!(info.ajp_port, Some(8009));
    assert_eq!(info.shutdown_port, Some(8005));
}

#[test]
fn splits_extra_deployments_into_configs_with_their_own_state() {
    let mut c = config();
    c.cwd = Some(PathBuf::from("web").into());
    for (k, v) in [
        ("deployment", "artifact"),
        ("artifact", "maven:web/pom.xml"),
        ("contextPath", "/web"),
        ("contextDescriptor", "web/context.xml"),
        (
            "extraDeployments",
            r#"[{"deployment":"artifact","artifact":"maven:service/pom.xml","artifactName":"service","contextPath":"/service","module":"service"},{"deployment":"directory","deploymentPath":"static"}]"#,
        ),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    let configs = deployment_configs(&c).unwrap();
    assert_eq!(configs.len(), 3);
    assert_eq!(configs[0], c);
    let base = Path::new("/base");
    assert_eq!(state_dir(base, &configs[0]), base);
    let service = &configs[1].extras.params;
    assert_eq!(service["artifact"], "maven:service/pom.xml");
    assert_eq!(service["contextPath"], "/service");
    // The first deployment's own fields don't leak into the others.
    assert!(!service.contains_key("contextDescriptor") && !service.contains_key("extraDeployments"));
    assert_eq!(configs[1].cwd.as_ref().map(|c| c.0.clone()), Some(PathBuf::from("service")));
    assert_eq!(state_dir(base, &configs[1]), base.join("deployments/1"));
    let static_dir = &configs[2].extras.params;
    assert_eq!((static_dir["deployment"].as_str(), static_dir["deploymentPath"].as_str()), ("directory", "static"));
    assert!(!static_dir.contains_key("artifact") && configs[2].cwd.is_none());
    assert_eq!(state_dir(base, &configs[2]), base.join("deployments/2"));

    c.extras.params.insert("extraDeployments".into(), "not json".into());
    assert!(deployment_configs(&c).is_err());
}

#[test]
fn deploys_every_deployment_with_its_own_context() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("Tomcat Home");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    let server = "<Server port='8005'><Service><Connector port='8080'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    fs::create_dir_all(root.join("WebRoot")).unwrap();
    fs::create_dir_all(root.join("Admin")).unwrap();
    archive(&root.join("service/target/service.war"), &[("WEB-INF/web.xml", "<web-app/>")]);
    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "Tomcat Home"),
        ("deployment", "directory"),
        ("deploymentPath", "WebRoot"),
        ("contextPath", "/"),
        (
            "extraDeployments",
            r#"[{"deployment":"artifact","artifact":"maven:service/pom.xml","artifactName":"service","module":"service"},{"deployment":"directory","deploymentPath":"Admin","contextPath":"/admin"}]"#,
        ),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    let cache = root.join("cache");
    let base = base_dir(&cache, &c.id);
    // A build recorded for the second deployment survives the runtime's recreation.
    let war = root.join("service/target/service.war");
    fs::create_dir_all(base.join("deployments/1")).unwrap();
    fs::write(base.join("deployments/1/artifact-id.txt"), "maven:service/pom.xml").unwrap();
    fs::write(base.join("deployments/1/artifact-path.txt"), war.to_string_lossy().as_bytes()).unwrap();
    prepare(root, &cache, &mut c).unwrap();
    let base = PathBuf::from(&c.env["CATALINA_BASE"]);
    let contexts = base.join("conf/Catalina/localhost");
    let doc_base = |name: &str| fs::read_to_string(contexts.join(name)).unwrap();
    assert!(doc_base("ROOT.xml").contains("WebRoot"));
    let service = base.join("deployments").join("1").join("deployment");
    assert!(doc_base("service.xml").contains(&format!("docBase=\"{}\"", escape(&service.to_string_lossy()))));
    assert!(service.join("WEB-INF/web.xml").is_file());
    assert!(base.join("deployments/1/artifact-path.txt").is_file());
    assert!(doc_base("admin.xml").contains("Admin"));

    // Redeploy touches each context; a context path used twice is refused.
    update(root, &cache, &c, "redeploy").unwrap();
    c.extras.params.insert(
        "extraDeployments".into(),
        r#"[{"deployment":"directory","deploymentPath":"Admin","contextPath":"/"}]"#.into(),
    );
    let error = prepare(root, &cache, &mut c).unwrap_err().to_string();
    assert!(error.contains("Two deployments use the application context /"), "{error}");
}

#[test]
fn deploys_recorded_exploded_artifact_directory_directly() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("Tomcat Home");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    let server = "<Server port='8005'><Service><Connector port='8080'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    let exploded = root.join("out/artifacts/EJSH_war_exploded");
    fs::create_dir_all(exploded.join("WEB-INF")).unwrap();
    fs::write(exploded.join("WEB-INF/web.xml"), "<web-app/>").unwrap();

    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "Tomcat Home"),
        ("deployment", "artifact"),
        ("artifact", "project:EJSH:war exploded"),
        ("artifactName", "EJSH"),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    let cache = root.join("cache");
    let base = base_dir(&cache, &c.id);
    fs::create_dir_all(&base).unwrap();
    fs::write(base.join("artifact-id.txt"), "project:EJSH:war exploded").unwrap();
    fs::write(base.join("artifact-path.txt"), exploded.to_string_lossy().as_bytes()).unwrap();

    prepare(root, &cache, &mut c).unwrap();
    let runtime = PathBuf::from(&c.env["CATALINA_BASE"]);
    let ctx = fs::read_to_string(runtime.join("conf/Catalina/localhost/EJSH.xml")).unwrap();
    assert!(ctx.contains(&format!("docBase=\"{}\"", escape(&exploded.to_string_lossy()))), "{ctx}");
    assert!(artifact_is_current(root, &runtime, &c, &[]));
}

#[test]
fn reads_catalina_and_localhost_logs_incrementally_ignoring_access_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("tomcat");
    fs::create_dir_all(&home).unwrap();
    let mut c = config();
    c.extras.params.insert("tomcatHome".into(), "tomcat".into());
    let cache = root.join("cache");

    // Missing logs directory returns an empty chunk without error.
    let empty = read_log(root, &cache, &c, "catalina", None, 0).unwrap();
    assert_eq!(empty.file, None);
    assert!(empty.text.is_empty());

    let logs = effective_base_dir(root, &cache, &c).unwrap().join("logs");
    fs::create_dir_all(&logs).unwrap();
    // Access logs must never match `localhost`.
    fs::write(logs.join("localhost_access_log.2026-12-02.txt"), "127.0.0.1 GET /\n").unwrap();
    assert_eq!(read_log(root, &cache, &c, "localhost", None, 0).unwrap().file, None);

    let cat_old = logs.join("catalina.2026-12-01.log");
    let cat_new = logs.join("catalina.2026-12-02.log");
    let loc_file = logs.join("localhost.2026-12-02.log");
    fs::write(&cat_old, "old line\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&cat_new, "first\n").unwrap();
    fs::write(&loc_file, "context initialized\n").unwrap();

    let first = read_log(root, &cache, &c, "catalina", None, 0).unwrap();
    assert_eq!(first.file.as_deref(), Some(cat_new.to_string_lossy().as_ref()));
    assert_eq!(first.text, "first\n");
    assert!(first.reset);

    let mut f = fs::OpenOptions::new().append(true).open(&cat_new).unwrap();
    writeln!(f, "second").unwrap();
    let delta = read_log(root, &cache, &c, "catalina", first.file.as_deref(), first.next_offset).unwrap();
    assert_eq!(delta.text, "second\n");
    assert!(!delta.reset);

    // Truncating resets offset and reads current content again.
    fs::write(&cat_new, "restarted\n").unwrap();
    let truncated = read_log(root, &cache, &c, "catalina", delta.file.as_deref(), delta.next_offset).unwrap();
    assert!(truncated.reset);
    assert_eq!(truncated.text, "restarted\n");

    let localhost = read_log(root, &cache, &c, "localhost", None, 0).unwrap();
    assert_eq!(localhost.file.as_deref(), Some(loc_file.to_string_lossy().as_ref()));
    assert_eq!(localhost.text, "context initialized\n");
}

#[test]
fn inspects_and_controls_individual_deployments() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("tomcat");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/10.1")],
    );
    let server = "<Server port='8005'><Service><Connector port='8080'/><Engine name='Catalina'><Host name='localhost'/></Engine></Service></Server>";
    fs::write(home.join("conf/server.xml"), server).unwrap();
    fs::create_dir_all(root.join("WebRoot/WEB-INF")).unwrap();
    fs::write(root.join("WebRoot/WEB-INF/web.xml"), "<web-app/>").unwrap();
    fs::create_dir_all(root.join("Admin/WEB-INF")).unwrap();
    fs::write(root.join("Admin/WEB-INF/web.xml"), "<web-app/>").unwrap();

    let mut c = config();
    for (k, v) in [
        ("tomcatHome", "tomcat"),
        ("deployment", "directory"),
        ("deploymentPath", "WebRoot"),
        ("contextPath", "/"),
        ("extraDeployments", r#"[{"deployment":"directory","deploymentPath":"Admin","contextPath":"/admin"}]"#),
    ] {
        c.extras.params.insert(k.into(), v.into());
    }
    let cache = root.join("cache");
    prepare(root, &cache, &mut c).unwrap();

    let contexts = effective_base_dir(root, &cache, &c).unwrap().join("conf/Catalina/localhost");
    let infos = deployment_info(root, &cache, &c).unwrap();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].descriptor_name, "ROOT");
    assert_eq!(infos[1].descriptor_name, "admin");

    assert_eq!(deployment_action(root, &cache, &c, 1, "undeploy").unwrap(), infos[1]);
    assert!(contexts.join("ROOT.xml").is_file());
    assert!(!contexts.join("admin.xml").exists());
    assert_eq!(deployment_info(root, &cache, &c).unwrap(), infos);

    assert_eq!(deployment_action(root, &cache, &c, 1, "deploy").unwrap(), infos[1]);
    assert!(contexts.join("admin.xml").is_file());

    // The running Tomcat may be reading the descriptor: it keeps the whole old one.
    let root_xml = contexts.join("ROOT.xml");
    let written = fs::read_to_string(&root_xml).unwrap();
    fs::write(&root_xml, "the old descriptor").unwrap();
    let mut reader = fs::File::open(&root_xml).unwrap();
    assert_eq!(deployment_action(root, &cache, &c, 0, "redeploy").unwrap(), infos[0]);
    let mut seen = String::new();
    std::io::Read::read_to_string(&mut reader, &mut seen).unwrap();
    assert_eq!(seen, "the old descriptor");
    assert_eq!(fs::read_to_string(&root_xml).unwrap(), written);
}

#[test]
fn strips_inline_contexts_in_server_xml_that_would_shadow_deployments() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("tomcat");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("conf")).unwrap();
    fs::write(home.join("bin/catalina.sh"), "").unwrap();
    fs::write(home.join("bin/catalina.bat"), "").unwrap();
    archive(
        &home.join("lib/catalina.jar"),
        &[("org/apache/catalina/util/ServerInfo.properties", "server.info=Apache Tomcat/8.5")],
    );
    let server = r#"<Server port="8005">
  <Service>
    <Connector port="8080"/>
    <Engine name="Catalina">
      <Host name="localhost">
        <!-- <Context path="" docBase="commented"/> -->
        <Context path="" docBase="C:/tomcat/webapps" debug="0" reloadable="true">
          <Resource name="jdbc/test" auth="Container"/>
        </Context>
        <Context path="/other" docBase="C:/tomcat/other" />
        <Context path="/ROOT" docBase="C:/tomcat/named-root" />
      </Host>
    </Engine>
  </Service>
</Server>"#;
    fs::write(home.join("conf/server.xml"), server).unwrap();
    let installed_descriptor = home.join("conf/Catalina/localhost/installed.xml");
    fs::create_dir_all(installed_descriptor.parent().unwrap()).unwrap();
    fs::write(&installed_descriptor, "<Context/>").unwrap();
    fs::create_dir_all(root.join("WebRoot/WEB-INF")).unwrap();
    fs::write(root.join("WebRoot/WEB-INF/web.xml"), "<web-app/>").unwrap();

    let mut c = config();
    for (k, v) in
        [("tomcatHome", "tomcat"), ("deployment", "directory"), ("deploymentPath", "WebRoot"), ("contextPath", "/")]
    {
        c.extras.params.insert(k.into(), v.into());
    }
    let cache = root.join("cache");
    prepare(root, &cache, &mut c).unwrap();

    let base = effective_base_dir(root, &cache, &c).unwrap();
    let patched = fs::read_to_string(base.join("conf/server.xml")).unwrap();
    assert!(patched.contains(r#"<!-- <Context path="" docBase="commented"/> -->"#));
    assert!(!patched.contains("C:/tomcat/webapps"), "default mode should strip inline root Context: {patched}");
    assert!(!patched.contains("jdbc/test"), "nested elements of stripped Context should be removed: {patched}");
    assert!(!patched.contains("C:/tomcat/other"), "default mode should strip all inline Contexts: {patched}");
    assert!(base.join("conf/Catalina/localhost/ROOT.xml").is_file());

    assert!(!base.join("conf/Catalina/localhost/installed.xml").exists());
    assert!(installed_descriptor.is_file());

    // When deployTomcatApps is enabled, keep non-conflicting inline Contexts but still strip conflicting ones.
    c.extras.params.insert("deployTomcatApps".into(), "true".into());
    prepare(root, &cache, &mut c).unwrap();
    let patched_keep = fs::read_to_string(base.join("conf/server.xml")).unwrap();
    assert!(
        !patched_keep.contains("C:/tomcat/webapps"),
        "conflicting inline root Context must still be stripped when deployTomcatApps=true: {patched_keep}"
    );
    assert!(
        patched_keep.contains("C:/tomcat/other"),
        "non-conflicting inline Context should remain when deployTomcatApps=true: {patched_keep}"
    );
    assert!(patched_keep.contains("C:/tomcat/named-root"), "/ROOT is not the root context: {patched_keep}");

    assert!(base.join("conf/Catalina/localhost/installed.xml").is_file());
    assert_eq!(fs::read_to_string(home.join("conf/server.xml")).unwrap(), server);
}

#[test]
fn strips_only_host_context_elements_matching_the_deployment_mode() {
    let xml = r#"<Server>
  <Context docBase="outside-before"/>
  <Host name="first">
    <Context docBase='nested-app' path='a&#x2f;b/'>
      <![CDATA[</Context><Host>]]>
      <Extension><Context docBase="nested-element"/></Extension>
    </Context>
    <!-- <Context path="" docBase="comment"/> -->
    <Context docBase='whitespace-app' path='/a/b '/>
    <Context path="/ROOT" docBase="named-root"/>
    <Extension><Context docBase="custom-extension"/></Extension>
  </Host>
  <Host name='second'><Context docBase='root-app' path=''/></Host>
  <Host name="empty"/>
  <Context docBase="outside-after"/>
  <![CDATA[<Context path="" docBase="cdata"/>]]>
</Server>"#;
    let paths = ["a#b", "ROOT"].map(descriptor_context_path).into();
    let filtered = strip_inline_contexts(xml, InlineContexts::StripConflicting(&paths)).unwrap();
    for removed in ["nested-app", "nested-element", "root-app"] {
        assert!(!filtered.contains(removed), "{filtered}");
    }
    for kept in ["whitespace-app", "named-root"] {
        assert!(filtered.contains(kept), "{filtered}");
    }

    let stripped = strip_inline_contexts(xml, InlineContexts::StripAll).unwrap();
    for removed in ["nested-app", "root-app", "whitespace-app", "named-root"] {
        assert!(!stripped.contains(removed), "{stripped}");
    }
    for result in [filtered, stripped] {
        for kept in [
            r#"<!-- <Context path="" docBase="comment"/> -->"#,
            r#"<![CDATA[<Context path="" docBase="cdata"/>]]>"#,
            "custom-extension",
            "outside-before",
            "outside-after",
        ] {
            assert!(result.contains(kept), "{result}");
        }
    }
}
