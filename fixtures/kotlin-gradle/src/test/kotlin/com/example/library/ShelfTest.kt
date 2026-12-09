package com.example.library

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull

// Calls Shelf the same way whether it is the Java class or its conversion to Kotlin.
class ShelfTest {
    @Test
    fun keepsTitlesUpToItsCapacity() {
        val shelf = Shelf("A")
        for (i in 1..Shelf.CAPACITY) {
            shelf.add("Book $i")
        }
        assertFalse(shelf.add("One more"))
        assertEquals("full", shelf.size())
        assertEquals(1.0, shelf.fill())
    }

    @Test
    fun findsLendsAndDescribes() {
        val shelf = Shelf("B")
        shelf.add("Kotlin in Action")
        shelf.add("dune")
        assertEquals("dune", shelf.find("DU"))
        assertNull(shelf.find("x"))
        assertEquals(2, shelf.lend("dune").let { shelf.lend("dune") })
        assertEquals(2, shelf.totalLoans())
        shelf.setNote("new")
        assertEquals("B: Kotlin in Action, dune (new)", shelf.describe())
        assertEquals(listOf("dune", "Kotlin in Action"), shelf.sorted())
        assertEquals("small", shelf.size())
        assertEquals("B", shelf.getLabel())
    }
}
