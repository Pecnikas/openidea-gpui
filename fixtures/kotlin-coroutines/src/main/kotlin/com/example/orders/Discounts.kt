@file:Suppress("unused")

package com.example.orders

/** An empty list as the default of an annotation, type parameters, infix calls and annotations in all their places. */
annotation class Season(val months: Array<String> = [])

interface Rule<in T, out R : Any> {
    fun apply(order: T): R
}

infix fun Int.percentOf(total: Int) = total * this / 100

@Season(months = ["June", "July"])
class Discounts<T>(@get:JvmName("limits") val limits: Map<T, Int>, val flags: List<@UnsafeVariance Int>) where T : Any {
    fun best(key: T, total: Int): Int? = limits[key]?.let { it percentOf total }

    fun names(labels: List<String>) = labels zip flags

    val defaults = mapOf("summer" to 10, "winter" to 20)
    val mask = 1 shl 3 or 1
}

inline fun <reified K, V> Map<K, V>.firstValue(): V? where K : Any = entries.firstOrNull { it.key is K }?.value
