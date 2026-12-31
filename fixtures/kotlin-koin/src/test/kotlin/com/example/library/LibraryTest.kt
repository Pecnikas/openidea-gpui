package com.example.library

import org.koin.core.context.startKoin
import org.koin.core.context.stopKoin
import org.koin.dsl.module
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals

class EmptyBookStore : BookStore {
    override fun all() = emptyList<Book>()
}

val emptyModule = module {
    single<BookStore> { EmptyBookStore() }
}

class LibraryTest {
    @AfterTest
    fun stop() = stopKoin()

    @Test
    fun `the module of the tests replaces the store`() {
        startKoin { modules(libraryModule, emptyModule) }
        assertEquals(emptyList(), Library().list())
    }
}
