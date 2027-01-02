package com.example.library

import org.koin.core.module.dsl.bind
import org.koin.core.module.dsl.singleOf
import org.koin.core.qualifier.named
import org.koin.dsl.module

val libraryModule = module {
    single<Int>(named("limit")) { 2 }
    singleOf(::SystemClock) { bind<Clock>() }
    single<BookStore> { MemoryBookStore(get(), get(named("limit"))) }
}
