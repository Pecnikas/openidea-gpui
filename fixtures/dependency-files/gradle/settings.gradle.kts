pluginManagement {
    repositories {
        gradlePluginPortal()
        maven("https://repo.example.com/plugins")
    }
}

dependencyResolutionManagement {
    versionCatalogs {
        create("testLibs") {
            version("kotest", "5.9.1")
            library("kotest", "io.kotest:kotest-runner-junit5:5.9.1")
        }
    }
}

rootProject.name = "fixture-library"
include(":core")
