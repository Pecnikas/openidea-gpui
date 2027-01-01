plugins {
    kotlin("jvm") version "2.1.0"
    id("com.gradleup.shadow") version "8.3.5" apply false
    alias(libs.plugins.ktlint)
    application
    `maven-publish`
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

kotlin {
    jvmToolchain(21)
}

application {
    mainClass = "org.example.library.AppKt"
}

sourceSets {
    named("main") { resources.srcDir("assets") }
}

// Prints a line.
tasks.register<DefaultTask>("report") {
    dependsOn("classes")
    doLast { println("Nothing to report") }
}

tasks.withType<Test> {
    useJUnitPlatform()
}

publishing {
    publications {
        create<MavenPublication>("library") { artifactId = "library" }
    }
}
