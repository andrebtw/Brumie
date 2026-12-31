// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.brumie.app.nav.RouteSource
import org.brumie.app.route.Field
import org.brumie.app.route.RoutePlanner
import org.brumie.app.search.SearchState
import org.brumie.app.search.searchHit
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.brumie.ffi.PlanState
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.TripOptions
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

private object NoRoutes : RouteSource {
    override fun options() = TripOptions(tollsAllowed = true, highwaysAllowed = true)
    override fun setOptions(o: TripOptions) = Unit
    override suspend fun plan(from: GeoPoint?, to: GeoPoint, onState: (PlanState, RoutePlan) -> Unit): Int? = null
}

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

    private val place = Screen.Place(hit, searching)
    private val routes = Screen.Routes(
        RoutePlanner(NoRoutes, CoroutineScope(Dispatchers.Unconfined), { null }, { null }, permitted = { true }), place,
    )
    private val field = Screen.Searching(SearchState(GeoPoint(0.0, 0.0)), SearchTarget.TripEnd(routes, Field.FROM))
    private val picking = Screen.PickPoint(routes, Field.TO)

    @Test fun backInTheRouteSelector() {
        assertSame("where it was opened", place, routes.back())
        assertSame("the end stays as it was", routes, field.back())
        assertSame(routes, picking.back())
    }

    /** The plan lives as long as one of these is shown. */
    @Test fun theSelectorOwnsItsSearchAndItsMap() {
        for (s in listOf(routes, field, picking)) assertSame(routes, s.routes)
        for (s in listOf(Screen.Browsing, searching, place, category, Screen.Driving)) assertNull(s.routes)
        assertTrue(routes.takesTaps)
        assertTrue(picking.takesTaps)
        assertFalse(field.takesTaps)
    }

    @Test fun screensNeverPrintThePlace() {
        assertFalse(Screen.Place(hit, searching).toString().contains("Blatin"))
        assertFalse(category.toString().contains("Blatin"))
    }
}
