plugins {
    kotlin("jvm") version "2.4.0"
    id("com.google.protobuf") version "0.9.5"
    application
}

repositories { mavenCentral() }

val grpc = "1.76.0"
val grpcKotlin = "1.4.3"
val protobuf = "4.33.0"

dependencies {
    implementation("io.grpc:grpc-netty-shaded:$grpc")
    implementation("io.grpc:grpc-protobuf:$grpc")
    // The Kotlin stub brings an older one than the generated code calls.
    implementation("io.grpc:grpc-stub:$grpc")
    implementation("io.grpc:grpc-kotlin-stub:$grpcKotlin")
    implementation("com.google.protobuf:protobuf-kotlin:$protobuf")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
}

protobuf {
    protoc { artifact = "com.google.protobuf:protoc:$protobuf" }
    plugins {
        create("grpc") { artifact = "io.grpc:protoc-gen-grpc-java:$grpc" }
        create("grpckt") { artifact = "io.grpc:protoc-gen-grpc-kotlin:$grpcKotlin:jdk8@jar" }
    }
    generateProtoTasks {
        all().forEach { task ->
            task.plugins { create("grpc"); create("grpckt") }
            task.builtins { create("kotlin") }
        }
    }
}

application { mainClass = "com.example.shop.MainKt" }
