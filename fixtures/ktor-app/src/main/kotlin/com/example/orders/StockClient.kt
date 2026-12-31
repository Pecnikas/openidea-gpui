package com.example.orders

import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import io.ktor.client.request.get
import io.ktor.client.statement.bodyAsText

/** Asks another service, whose address is only known at run time. */
class StockClient(private val base: String) : AutoCloseable {
    private val client = HttpClient(CIO)

    suspend fun of(sku: String): Int = client.get("$base/stock/$sku").bodyAsText().toInt()

    override fun close() = client.close()
}
