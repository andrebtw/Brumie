// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.search.SearchState
import org.brumie.app.search.searchHit
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenTest {
    private val hit = searchHit(HitKind.STREET, "Rue Blatin")
    private val other = searchHit(HitKind.POINT)
    private val searching = Screen.Searching(SearchState(GeoPoint(0.0, 0.0)), SearchTarget.PlaceSheet)
    private val category = Screen.Category(1u, listOf(hit), searching, GeoPoint(0.0, 0.0))

    @Test fun backLeadsWhereItCameFrom() {
        assertSame("the query is kept", searching, Screen.Place(hit, searching).back())
        assertSame(Screen.Browsing, Screen.Place(hit, Screen.Browsing).back())
        assertSame(category, Screen.Place(hit, category).back())
        assertSame(searching, category.back())
        assertSame(Screen.Browsing, searching.back())
        assertNull("the system handles it", Screen.Browsing.back())
    }

    @Test fun backNeverEndsATrip() = assertSame(Screen.Driving, Screen.Driving.back())

    @Test fun aPlaceTappedOnTheMapLeadsBackToTheMap() {
        assertSame(Screen.Browsing, Screen.Browsing.place(hit).back())
        assertSame(category, category.place(hit).back())
        // Over a place sheet: never back to the sheet before, nor to the search.
        assertSame(Screen.Browsing, Screen.Place(hit, searching).place(other).back())
        assertSame(category, Screen.Place(hit, category).place(other).back())
    }

    @Test fun pinsStayUnderAPlaceOfTheirCategory() {
        assertSame(category, category.pinned)
        assertSame(category, Screen.Place(hit, category).pinned)
        assertNull(Screen.Place(hit, searching).pinned)
        assertNull(Screen.Browsing.pinned)
    }

    @Test fun drivingAndSearchingTakeNoTaps() {
        for (s in listOf(Screen.Browsing, category, Screen.Place(hit, category))) assertTrue(s.takesTaps)
        for (s in listOf(Screen.Driving, searching)) assertFalse(s.takesTaps)
    }

    @Test fun screensNeverPrintThePlace() {
        assertFalse(Screen.Place(hit, searching).toString().contains("Blatin"))
        assertFalse(category.toString().contains("Blatin"))
    }
}
