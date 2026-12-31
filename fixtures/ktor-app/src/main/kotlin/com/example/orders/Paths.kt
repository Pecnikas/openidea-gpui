package com.example.orders

const val API = "/api"

/** The paths that the routes and the client share. Change one: the Endpoints tool window follows. */
object Paths {
    const val V1 = "$API/v1"
    const val ORDERS = "$V1/orders"

    object Stock {
        const val ROOT = "/stock"
        const val ITEM = ROOT + "/{sku}"
    }
}
