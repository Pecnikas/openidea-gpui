package com.example.library

import org.koin.core.component.KoinComponent
import org.koin.core.component.inject
import org.koin.core.context.startKoin

class Library : KoinComponent {
    private val books: BookStore by inject()
    private val notices by inject<Notices>()

    fun list() = books.all().map { "${it.title} (${it.year})" }

    fun announce() = notices.send(list().joinToString())
}

fun main() {
    startKoin { modules(libraryModule) }
    Library().list().forEach(::println)
}
