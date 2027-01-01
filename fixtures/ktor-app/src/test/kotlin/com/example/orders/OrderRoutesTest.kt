package com.example.orders

import io.ktor.client.request.basicAuth
import io.ktor.client.request.get
import io.ktor.client.request.post
import io.ktor.client.request.setBody
import io.ktor.client.statement.bodyAsText
import io.ktor.http.HttpStatusCode
import io.ktor.server.config.ApplicationConfig
import io.ktor.server.testing.testApplication
import kotlin.test.Test
import kotlin.test.assertEquals

class OrderRoutesTest {
    @Test
    fun `an added order is listed`() = testApplication {
        application { module() }
        assertEquals("ok", client.get("/health").bodyAsText())
        val added = client.post(Paths.ORDERS) {
            basicAuth("staff", "secret")
            setBody("two pencils")
        }
        assertEquals(HttpStatusCode.Created, added.status)
        assertEquals("1 two pencils", client.get("/api/v1/orders?q=pencil").bodyAsText())
        assertEquals("two pencils", client.get("/legacy/orders/1").bodyAsText())
        assertEquals("0 of p1", client.get("/api/v1/stock/p1").bodyAsText())
    }

    @Test
    fun `adding needs a password`() = testApplication {
        application { module() }
        assertEquals(HttpStatusCode.Unauthorized, client.post(Paths.ORDERS) { setBody("x") }.status)
    }

    @Test
    fun `the configuration gives the greeting`() = testApplication {
        environment { config = ApplicationConfig("application.conf") }
        assertEquals("Hello, Ada", client.get("/greeting/Ada").bodyAsText())
    }

    @Test
    fun `fails when asked to`() {
        assertEquals("false", System.getProperty("openidea.fail"))
    }
}
