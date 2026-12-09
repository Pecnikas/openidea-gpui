plugins {
    kotlin("jvm") version "2.0.21"
    application
}

group = "com.example"
version = "0.1.0"

repositories {
    mavenCentral()
}

dependencies {
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.9.0")
    testImplementation(kotlin("test"))
}

kotlin {
    jvmToolchain(21)
}

application {
    mainClass.set("com.example.orders.OrdersKt")
}

// The runtime classpath, one entry per line, for tests that start the program without Gradle.
tasks.register("printClasspath") {
    val classpath = sourceSets.main.get().runtimeClasspath
    doLast { classpath.forEach { println("CP " + it) } }
}
