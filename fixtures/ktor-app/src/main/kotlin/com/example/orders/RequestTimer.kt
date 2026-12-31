package com.example.orders

import io.ktor.server.application.createApplicationPlugin
import io.ktor.server.response.header
import io.ktor.util.AttributeKey

class RequestTimerConfig {
    var header = "X-Time"
}

private val started = AttributeKey<Long>("RequestStarted")

/** Tells in a response header how many microseconds a request took. */
val RequestTimer = createApplicationPlugin("RequestTimer", ::RequestTimerConfig) {
    val header = pluginConfig.header
    onCall { call -> call.attributes.put(started, System.nanoTime()) }
    onCallRespond { call ->
        val nanos = System.nanoTime() - call.attributes[started]
        call.response.header(header, (nanos / 1000).toString())
    }
}
