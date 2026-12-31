package com.example.orders

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/** Orders in memory, by their number, up to a limit. */
class Orders(private val limit: Int = 100) {
    private val byId = ConcurrentHashMap<Int, String>()
    private val last = AtomicInteger()

    // TODO: keep them in a database
    fun all(): List<String> = byId.toSortedMap().map { (id, text) -> "$id $text" }

    fun get(id: Int): String? = byId.get(id)

    fun add(text: String): Int {
        check(byId.size < limit) { "No more than $limit orders" }
        return last.incrementAndGet().also { byId[it] = text }
    }

    fun remove(id: Int): Boolean = byId.remove(id) != null
}
