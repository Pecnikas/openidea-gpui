plugins {
    kotlin("jvm") version "2.4.0"
    application
}

group = "com.example"
version = "0.1.0"

repositories {
    mavenCentral()
}

dependencies {
    implementation(platform("io.insert-koin:koin-bom:4.2.2"))
    implementation("io.insert-koin:koin-core")
    implementation("io.insert-koin:koin-annotations")
    testImplementation(kotlin("test"))
}

application {
    mainClass.set("com.example.library.LibraryKt")
}

tasks.test {
    useJUnitPlatform()
}
