#!/bin/bash
# JDKs, Maven, Gradle, the Java and Kotlin language servers and debuggers, async-profiler, the gshop
# project, and a Gradle and a Maven cache filled with what the tests' builds ask for.
. /opt/testenv/lib.sh
# gshop's toolchain is 17; JAVA and JDTLS_JAVA (versions.env) are the majors of the other two.
JDK17=${JDK17:-17.0.21.1+2}
JDK21=${JDK21:-21.0.13.1+2}
JDK25=${JDK25:-25.0.5.1+2}
MAVEN=${MAVEN:-3.9.16}
JAVA_DEBUG=${JAVA_DEBUG:-0.53.1}
JAVA_ANALYZER_VERSION=${JAVA_ANALYZER_VERSION:-0.3.41}
KMP_LSP=${KMP_LSP:-0.28.2}
ASYNC_PROFILER=${ASYNC_PROFILER:-4.6}
KOTLIN_DEBUG_ADAPTER=${KOTLIN_DEBUG_ADAPTER:-0.4.4}
# The sbt.version of generators/scala.toml.
SBT=${SBT:-1.11.7}

root=/opt/testenv
data=$root/data # GPUI_CHECK_DATA: an app data folder with its tools installed
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p $root/bin $data/tools/{jdks,jdtls,kotlin-lsp/bin,java-debug/bin,lombok} $data/language-server-runtimes

github=https://github.com
central=https://repo1.maven.org/maven2
# Maven Central answers 429 (Too Many Requests) now and then, for as long as a connection lives: a new
# process goes on from what the last one downloaded.
again() {
  local try
  for try in {1..40}; do
    "$@" && return
    echo "Try $try failed: $*" >&2
    sleep 10
  done
  return 1
}
unpack() { # <url> <folder> [tar options]
  mkdir -p "$2"
  again fetch "$1" "$work/archive"
  tar -xf "$work/archive" -C "$2" "${@:3}"
  rm "$work/archive"
}

# --- JDKs. 17 is only in the data folder: gradle_toolchain_e2e starts without one. The data folder has
# them as macOS bundles, where mixed_usages_e2e looks for them.
jdk() { # <version> <folder>
  local major=${1%%.*}
  unpack "$github/adoptium/temurin$major-binaries/releases/download/jdk-${1/+/%2B}/OpenJDK${major}U-jdk_x64_linux_hotspot_${1/+/_}.tar.gz" \
    "$2" --strip-components=1
  rm -rf "$2"/{jmods,man,legal}
}
jdk17=$data/tools/jdks/temurin-${JDK17%+*}/Contents/Home
jdk21=/usr/lib/jvm/temurin-21
jdk25=/usr/lib/jvm/temurin-25
jdk "$JDK17" $jdk17
jdk "$JDK21" $jdk21
jdk "$JDK25" $jdk25
rm {$jdk17,$jdk25}/lib/src.zip
mkdir -p "$data/tools/jdks/temurin-${JDK21%+*}/Contents"
ln -s $jdk21 "$data/tools/jdks/temurin-${JDK21%+*}/Contents/Home"
ln -s $jdk25 $data/language-server-runtimes/temurin-25
export JAVA_HOME=$jdk21 PATH=$jdk21/bin:$PATH

# A JVM reads neither the system's certificates nor https_proxy.
cat > "$work/Trust.java" <<'JAVA'
import java.io.*;
import java.security.KeyStore;
import java.security.cert.*;

class Trust {
    public static void main(String[] args) throws Exception {
        KeyStore store = KeyStore.getInstance("JKS");
        store.load(null, null);
        int n = 0;
        try (InputStream in = new FileInputStream(args[0])) {
            for (Certificate c : CertificateFactory.getInstance("X.509").generateCertificates(in))
                store.setCertificateEntry("system-" + n++, c);
        }
        try (OutputStream out = new FileOutputStream(args[1])) {
            store.store(out, "changeit".toCharArray());
        }
    }
}
JAVA
java "$work/Trust.java" "${SSL_CERT_FILE:-/etc/ssl/certs/ca-certificates.crt}" $root/cacerts
for home in $jdk17 $jdk21 $jdk25; do
  ln -sf $root/cacerts $home/lib/security/cacerts
done
if [[ ${https_proxy:-} =~ ^http://([^/:@]+):([0-9]+) ]]; then
  export JAVA_TOOL_OPTIONS="-Dhttps.proxyHost=${BASH_REMATCH[1]} -Dhttps.proxyPort=${BASH_REMATCH[2]}"
fi

# --- Language servers, debuggers, profiler
unpack "https://download.eclipse.org/jdtls/milestones/${JDTLS%-*}/jdt-language-server-$JDTLS.tar.gz" $data/tools/jdtls
rm -rf $data/tools/jdtls/config_*{win,mac,arm}*
# For the tests that start jdtls without the app's choice of a JDK to run it on.
cat > $root/bin/jdtls-jdk25 <<SH
#!/bin/sh
JAVA_HOME=$jdk25 exec $data/tools/jdtls/bin/jdtls "\$@"
SH
chmod +x $root/bin/jdtls-jdk25

unpack "https://download.jetbrains.com/language-server/kotlin-server/$KOTLIN_LSP/kotlin-server-$KOTLIN_LSP.tar.gz" \
  $data/tools/kotlin-lsp --strip-components=1 --exclude='*/jbr/legal' --exclude='*/jbr/include'
ln -s ../kotlin-lsp.sh $data/tools/kotlin-lsp/bin/kotlin-lsp

again fetch "$central/com/microsoft/java/com.microsoft.java.debug.plugin/$JAVA_DEBUG/com.microsoft.java.debug.plugin-$JAVA_DEBUG.jar" \
  $data/tools/java-debug/bin/com.microsoft.java.debug.plugin.jar

# Not on PATH: with a main Java server installed the app doesn't use it.
unpack "$github/Hessesian/kmp-lsp/releases/download/v$KMP_LSP/kmp-lsp-linux-x86_64.tar.gz" $root/kmp-lsp

unpack "$github/async-profiler/async-profiler/releases/download/v$ASYNC_PROFILER/async-profiler-$ASYNC_PROFILER-linux-x64.tar.gz" \
  $root/async-profiler --strip-components=1
fetch "$github/fwcd/kotlin-debug-adapter/releases/download/$KOTLIN_DEBUG_ADAPTER/adapter.zip" "$work/adapter.zip"
unzip -q "$work/adapter.zip" -d "$work"
mv "$work/adapter" $root/kotlin-debug-adapter

# --- Maven, sbt and Gradle
unpack "$central/org/apache/maven/apache-maven/$MAVEN/apache-maven-$MAVEN-bin.tar.gz" \
  $root/maven --strip-components=1

# Not its native clients, which only `sbt --client` runs.
unpack "$github/sbt/sbt/releases/download/v$SBT/sbt-$SBT.tgz" $root/sbt --strip-components=1 --exclude='*/sbtn-*'

export GRADLE_USER_HOME=$root/gradle-home
# Where the wrapper and the Tooling API look for a distribution before they download it.
gradle_dist() { # <version>: prints its home
  local url=https://services.gradle.org/distributions/gradle-$1-bin.zip dir
  dir=$GRADLE_USER_HOME/wrapper/dists/gradle-$1-bin/$(python3 - "$url" <<'PY'
import hashlib, sys
n, key = int(hashlib.md5(sys.argv[1].encode()).hexdigest(), 16), ""
while n:
    n, digit = divmod(n, 36)
    key = "0123456789abcdefghijklmnopqrstuvwxyz"[digit] + key
print(key)
PY
)
  mkdir -p "$dir"
  fetch "$url" "$work/gradle.zip"
  unzip -q "$work/gradle.zip" -d "$dir"
  rm "$work/gradle.zip"
  touch "$dir/gradle-$1-bin.zip.ok"
  echo "$dir/gradle-$1"
}
ln -s "$(gradle_dist "$GRADLE")" $root/gradle
ln -s "$(gradle_dist "$KOTLIN_LSP_GRADLE")" $root/gradle-kotlin-lsp
# The tests start many builds: a daemon none of them uses again goes soon.
echo org.gradle.daemon.idletimeout=120000 > $GRADLE_USER_HOME/gradle.properties
export PATH=$root/maven/bin:$root/gradle/bin:$PATH

# write <file>: stdin to a file in a folder that may not exist yet.
write() {
  mkdir -p "$(dirname "$1")"
  cat > "$1"
}

# --- gshop (GPUI_CHECK_PROJECT): the project of mixed_usages_e2e, gradle_toolchain_e2e, gradle_debug_e2e
# and gradle_super_e2e, written from what those tests read. They look for lines by number: Bootstrap.kt 6
# and 13, Main.kt 9, LedgerPaymentGateway.java 13.
gshop=$root/gshop
write $gshop/settings.gradle.kts <<'KTS'
pluginManagement {
    includeBuild("build-logic")
}

dependencyResolutionManagement {
    repositories { mavenCentral() }
}

rootProject.name = "gshop"

include(":app", ":core:model", ":core:util", ":data:api", ":data:impl", ":feature:orders", ":feature:billing")
KTS
write $gshop/gradle.properties <<'PROPERTIES'
org.gradle.jvmargs=-Xmx1g
PROPERTIES
write $gshop/.gitignore <<'IGNORE'
.gradle/
.kotlin/
build/
IGNORE
write $gshop/build-logic/settings.gradle.kts <<'KTS'
dependencyResolutionManagement {
    repositories { mavenCentral() }
}

rootProject.name = "build-logic"
KTS
write $gshop/build-logic/build.gradle.kts <<'KTS'
plugins { `groovy-gradle-plugin` }

dependencies { implementation("org.jetbrains.kotlin:kotlin-gradle-plugin:2.1.20") }
KTS
write $gshop/build-logic/src/main/groovy/shop.jvm.gradle <<'GROOVY'
plugins { id 'org.jetbrains.kotlin.jvm' }

kotlin { jvmToolchain(17) }

dependencies { testImplementation 'org.jetbrains.kotlin:kotlin-test-junit5' }

tasks.withType(Test).configureEach { useJUnitPlatform() }
GROOVY
module() { # <folder> <dependency>...
  local dir=$1 dependency
  shift
  {
    printf 'plugins { id("shop.jvm") }\n'
    [ $# = 0 ] || printf '\ndependencies {\n'
    for dependency in "$@"; do printf '    %s\n' "$dependency"; done
    [ $# = 0 ] || printf '}\n'
  } | write "$gshop/$dir/build.gradle.kts"
}
module core/model
module core/util 'implementation(project(":core:model"))'
module data/api 'api(project(":core:model"))'
module data/impl 'api(project(":data:api"))'
module feature/orders 'api(project(":data:api"))' 'implementation(project(":core:util"))'
module feature/billing 'api(project(":data:api"))'
write $gshop/app/build.gradle.kts <<'KTS'
plugins {
    id("shop.jvm")
    application
}

dependencies {
    implementation(project(":data:impl"))
    implementation(project(":feature:orders"))
    implementation(project(":feature:billing"))
}

application { mainClass.set("shop.app.MainKt") }
KTS

write $gshop/core/model/src/main/kotlin/shop/core/model/Money.kt <<'KT'
package shop.core.model

data class Money(val cents: Long) {
    operator fun plus(other: Money) = Money(cents + other.cents)

    operator fun times(count: Int) = Money(cents * count)
}
KT
write $gshop/core/model/src/main/kotlin/shop/core/model/Order.kt <<'KT'
package shop.core.model

data class OrderLine(val sku: String, val count: Int, val price: Money)

data class Order(val id: String, val lines: List<OrderLine>) {
    val total: Money get() = lines.fold(Money(0)) { sum, line -> sum + line.price * line.count }
}
KT
write $gshop/core/model/src/test/kotlin/shop/core/model/MoneyTest.kt <<'KT'
package shop.core.model

import kotlin.test.Test
import kotlin.test.assertEquals

class MoneyTest {
    @Test
    fun adds() = assertEquals(Money(350), Money(100) + Money(250))

    @Test
    fun multiplies() = assertEquals(Money(300), Money(100) * 3)

    @Test
    fun totalsAnOrder() =
        assertEquals(Money(700), Order("o-1", listOf(OrderLine("tea", 2, Money(350)))).total)
}
KT
write $gshop/core/util/src/main/java/shop/core/util/Formats.java <<'JAVA'
package shop.core.util;

import shop.core.model.Money;

public final class Formats {
    private Formats() {}

    public static String format(Money money) {
        return String.format("%d.%02d", money.getCents() / 100, money.getCents() % 100);
    }
}
JAVA
write $gshop/data/api/src/main/kotlin/shop/data/api/OrderRepository.kt <<'KT'
package shop.data.api

import shop.core.model.Order

interface OrderRepository {
    fun all(): List<Order>

    fun save(order: Order)
}
KT
write $gshop/data/api/src/main/kotlin/shop/data/api/PaymentGateway.kt <<'KT'
package shop.data.api

import shop.core.model.Money

data class PaymentResult(val accepted: Boolean, val reference: String)

interface PaymentGateway {
    fun charge(orderId: String, amount: Money): PaymentResult
}
KT
write $gshop/data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java <<'JAVA'
package shop.data.impl;

import java.util.ArrayList;
import java.util.List;
import shop.core.model.Money;
import shop.data.api.PaymentGateway;
import shop.data.api.PaymentResult;

public class LedgerPaymentGateway implements PaymentGateway {
    private final List<String> ledger = new ArrayList<>();
    @Override
    public PaymentResult charge(String orderId, Money amount) {
        ledger.add(orderId + " " + amount.getCents());
        return new PaymentResult(true, "ledger-" + ledger.size());
    }
}
JAVA
write $gshop/data/impl/src/main/java/shop/data/impl/TaxCalculator.java <<'JAVA'
package shop.data.impl;

import shop.core.model.Money;

public class TaxCalculator {
    public Money taxFor(Money net, double rate) {
        return new Money(Math.round(net.getCents() * rate));
    }
}
JAVA
write $gshop/data/impl/src/main/kotlin/shop/data/impl/TaxedTotals.kt <<'KT'
package shop.data.impl

import shop.core.model.Money

fun totalWithTax(net: Money, rate: Double): Money = net + TaxCalculator().taxFor(net, rate)
KT
write $gshop/data/impl/src/main/kotlin/shop/data/impl/InMemoryOrders.kt <<'KT'
package shop.data.impl

import shop.core.model.Order
import shop.data.api.OrderRepository

class InMemoryOrders : OrderRepository {
    private val orders = mutableListOf<Order>()

    override fun all(): List<Order> = orders

    override fun save(order: Order) {
        orders += order
    }
}
KT
write $gshop/feature/orders/src/main/kotlin/shop/orders/OrderService.kt <<'KT'
package shop.orders

import shop.core.model.Order
import shop.core.util.Formats
import shop.data.api.OrderRepository

data class OrderSummary(val id: String, val total: String)

class OrderService(private val repo: OrderRepository) {
    fun place(order: Order) = order.also(repo::save)

    fun summaries(): List<OrderSummary> = repo.all().map(::summarize)

    private fun summarize(order: Order) = OrderSummary(order.id, Formats.format(order.total))
}
KT
write $gshop/feature/billing/src/main/kotlin/shop/billing/BillingService.kt <<'KT'
package shop.billing

import shop.core.model.Money
import shop.core.model.Order
import shop.data.api.PaymentGateway
import shop.data.api.PaymentResult

class RetryingPaymentGateway(private val gateway: PaymentGateway) : PaymentGateway {
    override fun charge(orderId: String, amount: Money): PaymentResult {
        val first = gateway.charge(orderId, amount)
        return if (first.accepted) first else gateway.charge(orderId, amount)
    }
}

object FreePaymentGateway : PaymentGateway {
    override fun charge(orderId: String, amount: Money) = PaymentResult(true, "free")
}

class BillingService(gateway: PaymentGateway) {
    private val gateway: PaymentGateway = RetryingPaymentGateway(gateway)

    fun bill(order: Order): PaymentResult =
        if (order.total.cents == 0L) FreePaymentGateway.charge(order.id, order.total)
        else gateway.charge(order.id, order.total)
}
KT
# A deliberate error, which most of the tests replace.
write $gshop/feature/billing/src/main/kotlin/shop/billing/Broken.kt <<'KT'
package shop.billing

val broken: Int = "not a number"
KT
write $gshop/app/src/main/kotlin/shop/app/Bootstrap.kt <<'KT'
package shop.app

import shop.billing.BillingService
import shop.data.api.PaymentGateway
import shop.data.impl.InMemoryOrders
import shop.data.impl.LedgerPaymentGateway
import shop.orders.OrderService

class Shop(val orders: OrderService, gateway: PaymentGateway) { val billing = BillingService(gateway) }

fun bootstrap(): Shop {
    val orders = OrderService(InMemoryOrders())
    return Shop(orders, LedgerPaymentGateway())
}
KT
write $gshop/app/src/main/kotlin/shop/app/Main.kt <<'KT'
package shop.app

import shop.core.model.Money
import shop.core.model.Order
import shop.core.model.OrderLine

fun main() {
    val shop = bootstrap()
    val order = Order("o-1001", listOf(OrderLine("tea", 2, Money(450)), OrderLine("cup", 1, Money(1200))))
    shop.orders.place(order)
    println(shop.billing.bill(order))
    shop.orders.summaries().forEach { println("${it.id} ${it.total}") }
}
KT
mkdir "$work/wrapper"
touch "$work/wrapper/settings.gradle"
(cd "$work/wrapper" && gradle --no-daemon -q wrapper --gradle-version "$GRADLE")
mkdir -p $gshop/gradle
cp -r "$work/wrapper/gradle/wrapper" $gshop/gradle/
cp "$work/wrapper/gradlew" $gshop/

# --- The program kotlin_official_release_ten_no_delay_runs debugs, compiled (KOTLIN_PROBE_CONFIG).
probe=$root/kotlin-probe
named() { echo "rootProject.name = \"$2\"" | write "$1/settings.gradle.kts"; } # <folder> <name>
named $probe kotlin-probe
write $probe/build.gradle.kts <<'KTS'
plugins { kotlin("jvm") version "2.1.20" }
repositories { mavenCentral() }
tasks.register<Copy>("libraries") {
    from(configurations.runtimeClasspath)
    into(layout.buildDirectory.dir("libs"))
}
KTS
write $probe/src/main/kotlin/Main.kt <<'KT'
package org.example

fun main() {
    println("counting")
    for (i in 0..2) {
        println(i)
    }
}
KT

# --- The plugins and libraries of the builds the tests write themselves and of fixtures/kotlin-*:
# the same coordinates from the same repositories, each with the Gradle that builds them.
warm=$work/warm
named $warm/kotlin-2.0 warm
write $warm/kotlin-2.0/build.gradle.kts <<'KTS'
plugins {
    kotlin("jvm") version "2.0.21"
    application
}
repositories { mavenCentral() }
dependencies {
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.9.0")
    testImplementation(kotlin("test"))
    testImplementation("org.junit.jupiter:junit-jupiter:5.11.3")
}
kotlin { jvmToolchain(21) }
tasks.test { useJUnitPlatform() }
KTS
named $warm/kotlin-2.1 warm
write $warm/kotlin-2.1/build.gradle.kts <<'KTS'
plugins { kotlin("jvm") version "2.1.20" }
repositories { mavenCentral() }
dependencies { testImplementation("io.kotest:kotest-runner-junit5:5.9.1") }
tasks.test { useJUnitPlatform() }
KTS
named $warm/kmp warm
write $warm/kmp/build.gradle.kts <<'KTS'
plugins { kotlin("multiplatform") version "2.1.20" }
repositories { mavenCentral() }
kotlin {
    jvm()
    macosArm64 { binaries.executable() }
    macosX64 { binaries.executable() }
    linuxX64 { binaries.executable() }
    mingwX64 { binaries.executable() }
}
KTS
named $warm/java warm
write $warm/java/build.gradle.kts <<'KTS'
plugins {
    java
    jacoco
}
repositories { mavenCentral() }
dependencies {
    implementation("org.slf4j:slf4j-api:2.0.13")
    implementation("org.apache.commons:commons-lang3:3.14.0")
    testImplementation("org.junit.jupiter:junit-jupiter:5.10.2")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}
tasks.test { useJUnitPlatform() }
KTS
echo 'class A { int a() { return 1; } }' | write $warm/java/src/main/java/A.java
echo 'class ATest { @org.junit.jupiter.api.Test void a() { new A().a(); } }' | write $warm/java/src/test/java/ATest.java
echo 'class ATest { @kotlin.test.Test fun a() {} }' | write $warm/kotlin-2.0/src/test/kotlin/ATest.kt
echo 'class ASpec : io.kotest.core.spec.style.FunSpec({ test("a") {} })' | write $warm/kotlin-2.1/src/test/kotlin/ASpec.kt

cat > "$work/all.init.gradle" <<'GRADLE'
allprojects {
    tasks.register("downloadDependencies") {
        def files = provider { configurations.findAll { it.canBeResolved }.collect { it.incoming.files } }
        doLast { files.get().each { it.files } }
    }
}
GRADLE
builds() { # <folder> <gradle> <argument>...
  (cd "$1" && again "$2" --no-daemon -q --max-workers=2 -I "$work/all.init.gradle" \
    -Pkotlin.compiler.execution.strategy=in-process -Dorg.gradle.jvmargs=-Xmx1536m \
    "-Porg.gradle.java.installations.paths=$jdk17" "${@:3}")
}
builds $probe gradle libraries classes
cp -r $gshop "$work/gshop"
echo 'package shop.billing' > "$work/gshop/feature/billing/src/main/kotlin/shop/billing/Broken.kt"
builds "$work/gshop" ./gradlew build run downloadDependencies
builds $warm/kotlin-2.0 gradle build downloadDependencies
builds $warm/kotlin-2.0 $root/gradle-kotlin-lsp/bin/gradle downloadDependencies
builds $warm/kotlin-2.1 gradle build downloadDependencies
builds $warm/kmp gradle help
builds $warm/java gradle build jacocoTestReport downloadDependencies
echo 'dependencies { implementation("org.slf4j:slf4j-api:1.7.36") }' >> $warm/java/build.gradle.kts
sed -i '/slf4j-api:2/d' $warm/java/build.gradle.kts
builds $warm/java gradle downloadDependencies
# What the projects of generators/{kotlin,ktor,java,scala}.toml ask for.
named $warm/ktor warm
write $warm/ktor/build.gradle.kts <<'KTS'
plugins {
    kotlin("jvm") version "2.2.21"
    id("io.ktor.plugin") version "3.3.1"
}
repositories { mavenCentral() }
dependencies {
    implementation("io.ktor:ktor-server-core")
    implementation("io.ktor:ktor-server-netty")
    implementation("ch.qos.logback:logback-classic:1.5.20")
    testImplementation("io.ktor:ktor-server-test-host")
    testImplementation(kotlin("test"))
}
KTS
echo 'fun main() {}' | write $warm/ktor/src/main/kotlin/Main.kt
builds $warm/ktor gradle classes downloadDependencies
# The protobuf plugins of ide-lsp's real_servers.
for plugin in 0.8.19 0.9.4; do
  named $warm/protobuf-$plugin warm
  echo "plugins { \`java-library\`; id(\"com.google.protobuf\") version \"$plugin\" }" | write $warm/protobuf-$plugin/build.gradle.kts
  builds $warm/protobuf-$plugin gradle help
done
# SBT_OPTS and COURSIER_CACHE are in suites/jvm.env too.
export COURSIER_CACHE=$root/sbt-home/coursier
export SBT_OPTS="-Dsbt.global.base=$root/sbt-home/global -Dsbt.boot.directory=$root/sbt-home/boot -Dsbt.ivy.home=$root/sbt-home/ivy"
echo "sbt.version=$SBT" | write "$work/scala/project/build.properties"
write "$work/scala/build.sbt" <<'SCALA'
scalaVersion := "3.7.3"
libraryDependencies += "org.scalameta" %% "munit" % "1.2.1" % Test
SCALA
echo '@main def hello(): Unit = println("warm")' | write "$work/scala/src/main/scala/Main.scala"
(cd "$work/scala" && again $root/sbt/bin/sbt -batch compile Test/update)
rm -rf /tmp/.sbt # its sockets; the folder would stay root's
rm -rf $GRADLE_USER_HOME/{daemon,notifications,.tmp} $probe/{.gradle,.kotlin}
# Gradle deletes what it has not used for a month, counted from the day the image was built.
write $GRADLE_USER_HOME/init.d/keep-caches.gradle <<'GRADLE'
beforeSettings { it.caches { cleanup = Cleanup.DISABLED } }
GRADLE

python3 - $probe > $probe/launch.json <<'PY'
import glob, json, sys
probe = sys.argv[1]
extra = {
    "projectRoot": probe,
    "mainClass": "org.example.MainKt",
    "classPaths": [f"{probe}/build/classes/kotlin/main", *sorted(glob.glob(f"{probe}/build/libs/*.jar"))],
}
print(json.dumps({"name": "probe", "adapter": "kotlin-debug-adapter", "request": "launch", "program": None,
                  "args": [], "cwd": probe, "env": {}, "extraJson": json.dumps(extra)}, indent=2))
PY

# Maven: the lifecycle of a jar and a war, and the goals of the app (crates/ide-build/src/maven.rs).
plugin=org.apache.maven.plugins
write "$work/maven/pom.xml" <<'XML'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>warm</groupId><artifactId>warm</artifactId><version>1</version><packaging>pom</packaging>
  <modules><module>jar</module><module>war</module><module>plain</module></modules>
  <properties>
    <maven.compiler.release>21</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
</project>
XML
maven_module() { # <name>: the rest of its pom from stdin
  {
    echo "<project><modelVersion>4.0.0</modelVersion>"
    echo "<parent><groupId>warm</groupId><artifactId>warm</artifactId><version>1</version></parent><artifactId>$1</artifactId>"
    cat
    echo "</project>"
  } | write "$work/maven/$1/pom.xml"
  echo 'class A {}' | write "$work/maven/$1/src/main/java/A.java"
}
maven_module jar <<'XML'
  <dependencies><dependency>
    <groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope>
  </dependency></dependencies>
  <build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build>
XML
echo 'class ATest { @org.junit.jupiter.api.Test void a() {} }' | write "$work/maven/jar/src/test/java/ATest.java"
maven_module war <<'XML'
  <packaging>war</packaging>
  <build><plugins>
    <plugin><artifactId>maven-war-plugin</artifactId><version>3.4.0</version>
      <configuration><failOnMissingWebXml>false</failOnMissingWebXml></configuration></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>2.6</version>
      <executions><execution><phase>package</phase><goals><goal>jar</goal></goals></execution></executions></plugin>
  </plugins></build>
XML
maven_module plain <<'XML'
  <dependencies><dependency>
    <groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version><scope>test</scope>
  </dependency></dependencies>
XML
maven() {
  (cd "$work/maven" && again mvn -B -q -ntp -Daether.connector.http.useSystemProperties=true -Daether.connector.http.retryHandler.count=8 \
    "-Dmaven.repo.local=$root/m2" "$@")
}
maven clean package
maven $plugin:maven-help-plugin:3.5.1:effective-pom "-Doutput=$work/effective.xml" \
  $plugin:maven-dependency-plugin:3.8.1:tree -Dverbose > /dev/null
maven $plugin:maven-help-plugin:3.5.1:evaluate -Dexpression=project.version -DforceStdout > /dev/null
maven $plugin:maven-dependency-plugin:3.8.1:build-classpath > /dev/null
# The app takes the newest help plugin of the repository, which naming it by its prefix leaves there.
maven help:effective-pom "-Doutput=$work/effective.xml"
maven help:evaluate -Dexpression=project.version -DforceStdout > /dev/null
maven archetype:generate -DarchetypeGroupId=org.apache.maven.archetypes -DarchetypeArtifactId=maven-archetype-quickstart \
  -DarchetypeVersion=1.5 -DgroupId=warm -DartifactId=quickstart -Dversion=1 "-DoutputDirectory=$work" > /dev/null
maven -f "$work/quickstart/pom.xml" compile
write "$work/kotlin-maven/pom.xml" <<'XML'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>warm</groupId><artifactId>kotlin</artifactId><version>1</version>
  <dependencies>
    <dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId><version>2.2.21</version></dependency>
    <dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-test-junit5</artifactId><version>2.2.21</version><scope>test</scope></dependency>
    <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.13.4</version><scope>test</scope></dependency>
  </dependencies>
  <build><sourceDirectory>src/main/kotlin</sourceDirectory><plugins>
    <plugin><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId><version>2.2.21</version>
      <executions><execution><goals><goal>compile</goal><goal>test-compile</goal></goals></execution></executions></plugin>
    <plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.4</version></plugin>
  </plugins></build>
</project>
XML
echo 'fun main() {}' | write "$work/kotlin-maven/src/main/kotlin/Main.kt"
maven -f "$work/kotlin-maven/pom.xml" package

# The caches and the data folder are for whoever runs the tests.
for home in /root /home/*; do
  [ -d "$home" ] || continue
  mkdir -p "$home/.m2"
  ln -sfn $root/m2 "$home/.m2/repository"
  chown --reference="$home" -h "$home/.m2" "$home/.m2/repository"
done
chmod -R a+rwX $data $gshop $probe $GRADLE_USER_HOME $root/m2 $root/sbt-home
