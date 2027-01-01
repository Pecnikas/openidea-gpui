package com.example.orders

import io.ktor.server.application.Application
import io.ktor.server.application.install
import io.ktor.server.auth.Authentication
import io.ktor.server.auth.UserIdPrincipal
import io.ktor.server.auth.basic
import io.ktor.server.sse.SSE
import io.ktor.server.websocket.WebSockets

/** Started by `application.conf`. */
fun Application.module() {
    val unused = "an unused variable"
    install(RequestTimer) { header = "X-Handled-In" }
    install(SSE)
    install(WebSockets)
    install(Authentication) {
        basic("staff") {
            validate { given -> UserIdPrincipal(given.name).takeIf { given.password == "secret" } }
        }
        basic("admin") {
            validate { given -> UserIdPrincipal(given.name).takeIf { given.name == "admin" } }
        }
    }
    val settings = environment.config.config("orders")
    val limit = settings.config("storage").propertyOrNull("limit")?.getString()?.toInt() ?: 100
    configureOrderRouting(Orders(limit))
    configureSiteRouting(greeting = environment.config.propertyOrNull("orders.greeting")?.getString() ?: "Hello")
}
