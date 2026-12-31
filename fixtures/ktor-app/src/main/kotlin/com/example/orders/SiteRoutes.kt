package com.example.orders

import io.ktor.server.application.Application
import io.ktor.server.http.content.staticResources
import io.ktor.server.plugins.swagger.swaggerUI
import io.ktor.server.response.respondText
import io.ktor.server.routing.get
import io.ktor.server.routing.routing
import io.ktor.server.sse.sse
import io.ktor.server.websocket.webSocket
import io.ktor.sse.ServerSentEvent
import io.ktor.websocket.Frame
import io.ktor.websocket.readText

fun Application.configureSiteRouting(greeting: String) {
    routing {
        get("/health") { call.respondText("ok") }
        get("${Paths.V1}${Paths.Stock.ITEM}") { call.respondText("0 of ${call.parameters["sku"]}") }
        get("/greeting/{name?}") { call.respondText("$greeting, ${call.parameters["name"] ?: "you"}") }
        sse("/events") { send(ServerSentEvent("ready")) }
        webSocket("/echo") {
            for (frame in incoming) if (frame is Frame.Text) send(Frame.Text(frame.readText()))
        }
        staticResources("/assets", "static")
        swaggerUI(path = "swagger", swaggerFile = "openapi/documentation.yaml")
    }
}
