//! Languages & Frameworks › Java and Build Tools › Gradle (web: `LanguagePages.tsx` `JavaPage`,
//! `GradlePage.tsx`). The JDK pickers list the SDKs page's registry (detected and added JDKs); the
//! next Gradle sync and jdtls start use the choice.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.java", groups::LANGUAGES, "Java")
            .order(45)
            .keywords(&["jdk", "jdtls", "language level", "project sdk"])
            .project_scope()
            .section(Section::new(
                "Project JDK",
                vec![
                    sdk_picker(
                        "SDK",
                        SdkKind::Jdk,
                        "languages.java.jdk",
                        "Auto (per module, the JDK of its Java version)",
                    ),
                    Opt::text("languages.java.jdk", "JDK home"),
                    Opt::select(
                        "languages.java.languageLevel",
                        "Language level",
                        &[("", "SDK default"), ("8", "8"), ("11", "11"), ("17", "17"), ("21", "21"), ("25", "25")],
                    ),
                ],
            ))
            .section(Section::new(
                "Java Language Server",
                vec![
                    Opt::text("languages.java.jdtlsVmArgs", "JVM options")
                        .hint("Extra JVM options for jdtls, space-separated, e.g. -Xmx4G"),
                    Opt::toggle("languages.java.jdtlsShared", "Share one language server across builds"),
                ],
            )),
        PageSpec::new("build.gradle", groups::BUILD, "Build Tools › Gradle")
            .order(20)
            .keywords(&["gradle jvm", "wrapper", "gradle home", "kotlin"])
            .project_scope()
            .section(Section::new(
                "Gradle",
                vec![
                    Opt::select(
                        "languages.java.gradle.distribution",
                        "Distribution",
                        &[("wrapper", "Wrapper"), ("local", "Local installation")],
                    ),
                    Opt::text("languages.java.gradle.home", "Gradle home").hint("Used only for a local installation."),
                    Opt::text("languages.java.gradle.userHome", "Gradle user home")
                        .hint("Empty: Gradle's default (~/.gradle)."),
                    sdk_picker("Gradle JVM", SdkKind::Jdk, "languages.java.gradle.jvm", "Project JDK"),
                    Opt::select(
                        "languages.java.gradle.runUsing",
                        "Build and run using",
                        &[("gradle", "Gradle"), ("ide", "OpenIDEA")],
                    ),
                ],
            )),
    ]
}
