plugins {
    kotlin("jvm") version "2.1.0"
    id("com.gradleup.shadow") version "8.3.5"
    alias(libs.plugins.ktlint)
    application
}

group = "org.example.library"
version = "1.2.0"

val junitVersion = "5.11.3"

repositories {
    mavenCentral()
    maven("https://repo.example.com/releases")
}

dependencies {
    api(project(":core"))
    implementation(libs.ktor.client)
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    compileOnly("org.jetbrains:annotations:26.0.1")
    runtimeOnly("ch.qos.logback:logback-classic:1.5.12")
    testImplementation(platform("org.junit:junit-bom:$junitVersion"))
    testImplementation(kotlin("test"))
}

tasks.register("report") {
    group = "documentation"
    doLast { println("Nothing to report") }
}

tasks.test {
    useJUnitPlatform()
}
