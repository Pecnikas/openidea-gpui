package com.example.orders

import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import io.ktor.client.plugins.defaultRequest
import io.ktor.client.request.get
import io.ktor.client.request.request
import io.ktor.client.request.setBody
import io.ktor.client.statement.bodyAsText
import io.ktor.http.HttpMethod
import io.ktor.http.appendPathSegments

/** Calls the service over the network: Find Clients on its routes lists these as possible ones. */
class OrdersClient : AutoCloseable {
    private val client = HttpClient(CIO) {
        defaultRequest { url("http://localhost:8080/api/v1/") }
    }

    suspend fun all(): String = client.get("orders").bodyAsText()

    suspend fun one(id: Int): String = client.get { url { appendPathSegments("orders", "$id") } }.bodyAsText()

    suspend fun add(text: String): String = client.request("orders") {
        method = HttpMethod.Post
        setBody(text)
    }.bodyAsText()

    // A leading slash leaves the path of the base URL out.
    suspend fun health(): String = client.get("/health").bodyAsText()

    override fun close() = client.close()
}
