package com.example.library

data class Book(val title: String, val year: Int)

interface BookStore {
    fun all(): List<Book>
}

interface Clock {
    fun year(): Int
}

class SystemClock : Clock {
    override fun year() = java.time.Year.now().value
}

class MemoryBookStore(private val clock: Clock, private val limit: Int) : BookStore {
    override fun all() = listOf(Book("Trees", 1998), Book("Rivers", clock.year())).take(limit)
}
