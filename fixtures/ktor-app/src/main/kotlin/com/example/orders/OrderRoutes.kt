package com.example.orders

import io.ktor.http.HttpStatusCode
import io.ktor.server.application.Application
import io.ktor.server.auth.authenticate
import io.ktor.server.request.receiveText
import io.ktor.server.response.respond
import io.ktor.server.response.respondText
import io.ktor.server.routing.Route
import io.ktor.server.routing.delete
import io.ktor.server.routing.get
import io.ktor.server.routing.post
import io.ktor.server.routing.route
import io.ktor.server.routing.routing

fun Application.configureOrderRouting(orders: Orders) {
    routing {
        route(Paths.ORDERS) {
            get {
                val word = call.request.queryParameters["q"].orEmpty()
                call.respondText(orders.all().filter { word in it }.joinToString("\n"))
            }
            orderById(orders)
            staffOnly {
                post {
                    call.respondText(orders.add(call.receiveText()).toString(), status = HttpStatusCode.Created)
                }
                authenticate("admin") {
                    delete("/{id}") {
                        val removed = orders.remove(call.parameters["id"]?.toIntOrNull() ?: 0)
                        call.respond(if (removed) HttpStatusCode.NoContent else HttpStatusCode.NotFound)
                    }
                }
            }
        }
        // The same function mounted once more.
        route("/legacy/orders") { orderById(orders) }
    }
}

private fun Route.orderById(orders: Orders) {
    get("/{id}") {
        val order = call.parameters["id"]?.toIntOrNull()?.let(orders::get)
        if (order == null) call.respond(HttpStatusCode.NotFound) else call.respondText(order)
    }
}

private fun Route.staffOnly(build: Route.() -> Unit) = authenticate("staff", build = build)
