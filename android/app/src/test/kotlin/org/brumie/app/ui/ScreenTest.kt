// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.search.SearchState
import org.brumie.app.search.searchHit
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class ScreenTest {
    private val search = SearchState(GeoPoint(0.0, 0.0))
    private val hit = searchHit(HitKind.STREET, "Rue Blatin")

    @Test fun backGoesOneStep() {
        val place = Screen.Place(search, hit)
        val searching = place.back() as Screen.Searching
        assertSame("the query is kept", search, searching.search)
        assertSame(Screen.Browsing, searching.back())
        assertNull("the system handles it", Screen.Browsing.back())
    }

    @Test fun backNeverEndsATrip() = assertSame(Screen.Driving, Screen.Driving.back())

    @Test fun screensNeverPrintThePlace() {
        assertFalse(Screen.Place(search, hit).toString().contains("Blatin"))
    }
}
