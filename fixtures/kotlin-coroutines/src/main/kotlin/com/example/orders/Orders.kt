package com.example.orders

import kotlinx.coroutines.CoroutineName
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.yield

// A few coroutines in different states for the debugger's Coroutines tab: `checkout` and
// `audit` wait in `delay`, `report` is created but not started, `pricing` runs on Default.
// A breakpoint in `tick` stops in `pricing`, resumed after `yield` (Frames shows `priceLoop`'s
// caller across the suspension).

suspend fun fetchPrice(item: String): Int {
    delay(60_000) // suspension point: fetchPrice <- loadCart <- checkout
    return item.length * 10
}

suspend fun loadCart(items: List<String>): Int {
    var total = 0
    for (item in items) {
        total += fetchPrice(item)
    }
    return total
}

suspend fun audit() = coroutineScope {
    delay(60_000)
}

fun tick() {
    Thread.sleep(10)
}

suspend fun priceLoop() {
    while (true) {
        yield() // suspension point: priceLoop <- pricing
        tick()
    }
}

fun main() = runBlocking(CoroutineName("main")) {
    launch(CoroutineName("checkout")) { println("total " + loadCart(listOf("apple", "pear"))) }
    launch(CoroutineName("audit")) { audit() }
    val report = async(CoroutineName("report"), start = kotlinx.coroutines.CoroutineStart.LAZY) { 42 }
    launch(Dispatchers.Default + CoroutineName("pricing")) { priceLoop() }
    yield() // `checkout` and `audit` run up to their `delay` first
    withContext(Dispatchers.IO) { println("READY") }
    delay(120_000)
    println(report.await())
}
