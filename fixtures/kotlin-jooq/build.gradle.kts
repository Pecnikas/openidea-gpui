plugins {
    kotlin("jvm") version "2.0.21"
    id("org.jooq.jooq-codegen-gradle") version "3.21.10"
}

group = "com.example"
version = "0.1.0"

repositories {
    mavenCentral()
}

dependencies {
    implementation("org.jooq:jooq:3.21.10")
    jooqCodegen("org.jooq:jooq-meta-extensions:3.21.10")
}

kotlin {
    jvmToolchain(21)
}

// The classes in src/generated are checked in, cut down to what the example needs. `gradle jooqCodegen` writes them in
// full from the migrations, without a database.
sourceSets.main {
    kotlin.srcDir("src/generated/kotlin")
}

jooq {
    configuration {
        generator {
            name = "org.jooq.codegen.KotlinGenerator"
            database {
                name = "org.jooq.meta.extensions.ddl.DDLDatabase"
                properties {
                    property {
                        key = "scripts"
                        value = "src/main/resources/db/migration/*.sql"
                    }
                    property {
                        key = "sort"
                        value = "flyway"
                    }
                    property {
                        key = "defaultNameCase"
                        value = "lower"
                    }
                }
            }
            target {
                packageName = "com.example.orders.db"
                directory = "src/generated/kotlin"
            }
        }
    }
}
