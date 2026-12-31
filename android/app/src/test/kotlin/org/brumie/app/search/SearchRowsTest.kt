// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import org.brumie.app.R
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.brumie.ffi.PlaceIcon
import org.brumie.ffi.SearchAnswer
import org.brumie.ffi.SearchHit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A hit at 0, 0 with these texts. */
internal fun searchHit(
    kind: HitKind,
    name: String = "",
    house: String = "",
    street: String = "",
    town: String = "",
    detail: String = "",
    place: GeoPoint = GeoPoint(0.0, 0.0),
) = SearchHit(kind, 0u, PlaceIcon.OTHER, name, house, street, town, detail, place, 0.0)

private const val PHARMACY: UShort = 8u

class SearchRowsTest {
    private val street = searchHit(HitKind.STREET, "Rue de la Pharmacie")
    private val pharmacy = searchHit(HitKind.PLACE, "Pharmacie").copy(category = PHARMACY, icon = PlaceIcon.PHARMACY)

    private fun rows(vararg hits: SearchHit, category: UShort? = PHARMACY) =
        searchRows(SearchAnswer(hits.toList(), category))

    private fun categoryAt(hits: Int): Int =
        rows(*Array(hits) { street }).indexOfFirst { it is SearchRow.Category }

    @Test fun theCategoryRowStandsFourthOrLast() {
        assertEquals(3, categoryAt(20))
        assertEquals(3, categoryAt(3))
        assertEquals(2, categoryAt(2))
        assertEquals(0, categoryAt(0))
        assertEquals(21, rows(*Array(20) { street }).size)
    }

    @Test fun theCategoryRowLooksLikeItsPlaces() {
        fun row(vararg hits: SearchHit) = rows(*hits).filterIsInstance<SearchRow.Category>().single()
        assertEquals(PlaceIcon.PHARMACY, row(street, pharmacy).icon)
        assertEquals(PlaceIcon.OTHER, row(street).icon)
        assertEquals(R.string.category_all_8, row(street).title)
        assertEquals(PHARMACY, row(street).id)
    }

    @Test fun noRowWithoutAKnownCategory() {
        for (id in listOf<UShort?>(null, 0u, 999u)) {
            assertTrue(rows(street, category = id).single() is SearchRow.Hit)
        }
    }

    @Test fun saysWhenNothingWasFound() {
        val state = SearchState(GeoPoint(0.0, 0.0))
        fun line(query: String, vararg hits: SearchHit, category: UShort? = null): Int? {
            state.answer(query, SearchAnswer(hits.toList(), category))
            return state.emptyLine(state.rows)
        }
        fun lineOfAField() = state.emptyLine(state.rows.filterIsInstance<SearchRow.Hit>())
        assertNull("not before an answer", state.emptyLine(state.rows))
        assertNull("an empty field looks for nothing", line(""))
        assertEquals(R.string.search_nothing, line("xyz"))
        assertEquals(R.string.search_nothing, lineOfAField())
        assertNull(line("  "))
        assertNull(line("rue", street))
        assertNull(lineOfAField())
        assertNull(line("pharmacie", category = PHARMACY))
        assertEquals("a category is no end of a trip", R.string.search_no_category, lineOfAField())
    }

    @Test fun nothingPrintsTheSearch() {
        val state = SearchState(GeoPoint(3.08, 45.77))
        state.answer("Blatin", SearchAnswer(listOf(street), PHARMACY))
        for (t in state.rows.map { it.toString() } + state.toString()) {
            for (secret in listOf("Blatin", "Pharmacie", "45.77")) assertFalse(t.contains(secret))
        }
    }
}
