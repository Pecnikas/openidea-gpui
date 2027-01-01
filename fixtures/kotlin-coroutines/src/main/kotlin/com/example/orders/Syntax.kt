@file:Suppress("unused", "UNUSED_PARAMETER")

package com.example.orders

/** A little of everything in Kotlin's syntax, to look at its colours. */
annotation class Tagged(val tags: Array<String> = [], val level: Int = 0)

typealias Loader<T> = suspend (id: String) -> T

@JvmInline
value class Pence(val amount: Long) {
    operator fun plus(other: Pence) = Pence(amount + other.amount)
}

@Tagged(tags = ["box", "sample"], level = 1)
data class Box<T : Any, K>(val item: T, var count: Int = 0) : Comparable<Box<T, K>> where K : Comparable<K> {
    override fun compareTo(other: Box<T, K>): Int = count compareTo other.count

    infix fun joins(other: Box<T, K>): Box<T, K> = this

    override fun toString(): String = super.toString() + this@Box.count
}

inline fun <reified T> List<Any>.only(crossinline check: (T) -> Boolean): List<T> {
    val found = mutableListOf<T>()
    forEach { if (it is T && check(it)) found.add(it) }
    return found
}

suspend fun <R> load(ids: List<String>, loader: Loader<R>): Map<String, R> {
    val loaded = mutableMapOf<String, R>()
    ids.forEach outer@{ id ->
        if (id.isEmpty()) return@outer
        loaded[id] = loader(id)
    }
    return loaded
}

fun report(numbers: List<Int>): String {
    val pairs = mapOf("one" to 1, "two" to 2)
    val steps = (1 until 10 step 2) + (10 downTo 1)
    val zipped = numbers zip listOf(3).plus(4)
    return with(StringBuilder()) {
        append("""
            ${pairs.size} pairs, $steps
            ${zipped.size} zipped
        """.trimIndent())
        this@with.toString()
    }
}
