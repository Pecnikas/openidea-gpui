pluginManagement {
    repositories {
        gradlePluginPortal()
        maven("https://repo.example.com/plugins")
    }
}

rootProject.name = "fixture-library"
include(":core")
