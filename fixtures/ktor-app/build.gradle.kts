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
    implementation(platform("io.ktor:ktor-bom:3.6.0"))
    implementation("io.ktor:ktor-server-netty")
    implementation("io.ktor:ktor-server-auth")
    implementation("io.ktor:ktor-server-sse")
    implementation("io.ktor:ktor-server-swagger")
    implementation("io.ktor:ktor-server-websockets")
    implementation("io.ktor:ktor-client-cio")
    implementation("ch.qos.logback:logback-classic:1.5.18")
    testImplementation("io.ktor:ktor-server-test-host")
    testImplementation("org.wiremock:wiremock:3.13.1")
    testImplementation(kotlin("test"))
}

application {
    mainClass.set("io.ktor.server.netty.EngineMain")
}

tasks.test {
    useJUnitPlatform()
    // `gradle test -PopenideaFail` runs the intentionally failing test.
    systemProperty("openidea.fail", project.hasProperty("openideaFail").toString())
}
