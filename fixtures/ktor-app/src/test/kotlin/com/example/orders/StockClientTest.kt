package com.example.orders

import com.github.tomakehurst.wiremock.WireMockServer
import com.github.tomakehurst.wiremock.client.WireMock.get
import com.github.tomakehurst.wiremock.client.WireMock.ok
import com.github.tomakehurst.wiremock.client.WireMock.urlPathEqualTo
import com.github.tomakehurst.wiremock.client.WireMock.urlPathMatching
import com.github.tomakehurst.wiremock.core.WireMockConfiguration.options
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlinx.coroutines.runBlocking

/** Go to Declaration on the URL of a stub opens `StockClient`, and the other way round. */
class StockClientTest {
    private val server = WireMockServer(options().dynamicPort())

    @BeforeTest
    fun start() = server.start()

    @AfterTest
    fun stop() = server.stop()

    @Test
    fun `the stock is what the other service says`() = runBlocking {
        server.stubFor(get(urlPathMatching("/stock/[a-z0-9]+")).willReturn(ok("0")))
        server.stubFor(get(urlPathEqualTo("/stock/p1")).willReturn(ok("3")))
        StockClient(server.baseUrl()).use {
            assertEquals(3, it.of("p1"))
            assertEquals(0, it.of("p2"))
        }
    }
}
