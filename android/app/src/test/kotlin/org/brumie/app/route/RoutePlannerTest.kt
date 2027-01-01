// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.brumie.app.R
import org.brumie.app.nav.RouteSource
import org.brumie.app.search.SearchState
import org.brumie.app.search.searchHit
import org.brumie.app.ui.Screen
import org.brumie.app.ui.SearchTarget
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.brumie.ffi.NoHandle
import org.brumie.ffi.PlanState
import org.brumie.ffi.RouteCardInfo
import org.brumie.ffi.RouteKind
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.TripOptions
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

private fun card(kind: RouteKind) = RouteCardInfo(listOf(kind), 1000.0, 60.0, false, 0.0)

/** One call of [RouteSource.plan]; the test plays its answers. */
private class Asked(val from: GeoPoint?, val to: GeoPoint, val onState: (PlanState, RoutePlan) -> Unit) {
    val plan = RoutePlan(NoHandle)
    val reason = CompletableDeferred<Int?>()
    var cancelled = false

    fun show(vararg kinds: RouteKind, done: Boolean = false) =
        onState(PlanState(kinds.size.toUInt(), done, kinds.map(::card)), plan)
}

private class FakeSource : RouteSource {
    var current = TripOptions(tollsAllowed = true, highwaysAllowed = true)
    val asked = mutableListOf<Asked>()

    override fun options() = current
    override fun setOptions(o: TripOptions) { current = o }
    override suspend fun plan(from: GeoPoint?, to: GeoPoint, onState: (PlanState, RoutePlan) -> Unit): Int? {
        val call = Asked(from, to, onState).also { asked += it }
        try {
            return call.reason.await()
        } finally {
            call.cancelled = !call.reason.isCompleted
        }
    }
}

class RoutePlannerTest {
    private val here = GeoPoint(3.0, 45.0)
    private val station = RouteEnd.Picked(searchHit(HitKind.PLACE, "Gare", place = GeoPoint(3.1, 45.1)))
    private val square = RouteEnd.Picked(searchHit(HitKind.PLACE, "Jaude", place = GeoPoint(3.2, 45.2)))
    private val source = FakeSource()
    private var position: GeoPoint? = here
    private var simulated: GeoPoint? = null
    private var allowed = true

    private fun planner(permitted: Boolean = true): RoutePlanner {
        allowed = permitted
        return RoutePlanner(source, CoroutineScope(Dispatchers.Unconfined), { position }, { simulated }, { allowed })
    }

    /** From the position to the station, asked for. */
    private fun planned() = planner().apply { setEnd(Field.TO, station) }

    private fun ends(planner: RoutePlanner) = planner.from to planner.to

    @Test fun swapExchangesTheEnds() {
        val planner = planned()
        planner.swap()
        assertEquals(station to RouteEnd.MyLocation, ends(planner))
        assertEquals("plans again", 2, source.asked.size)
        assertEquals(station.hit.place to here, source.asked[1].from to source.asked[1].to)
        assertTrue(source.asked[0].cancelled)
    }

    @Test fun lateCardsOfAnOldPlanAreDropped() {
        val planner = planned()
        val old = source.asked[0]
        old.show(RouteKind.FASTEST)
        planner.setOptions(TripOptions(tollsAllowed = false, highwaysAllowed = true))
        assertTrue(old.cancelled)
        assertTrue("the old cards go at once", planner.cards.isEmpty())
        assertNull("and their plan, which is freed", planner.plan)
        val new = source.asked[1]
        new.show(RouteKind.ECO)
        old.show(RouteKind.FASTEST, RouteKind.SHORTEST, done = true)
        assertEquals(listOf(card(RouteKind.ECO)), planner.cards)
        assertSame(new.plan, planner.plan)
        assertTrue(planner.computing)
    }

    @Test fun optionsGoToTheSession() {
        source.current = TripOptions(tollsAllowed = false, highwaysAllowed = true)
        val planner = planned()
        assertFalse("those of the session at first", planner.options.tollsAllowed)
        val none = TripOptions(tollsAllowed = false, highwaysAllowed = false)
        planner.setOptions(none)
        assertEquals(none, source.current)
        assertEquals(none, planner.options)
    }

    @Test fun startNeedsMyLocation() {
        val planner = planned()
        assertNotNull("no card yet", planner.startBlocker)
        source.asked.last().show(RouteKind.FASTEST)
        assertNull(planner.startBlocker)
        planner.swap()
        source.asked.last().show(RouteKind.FASTEST)
        assertEquals(1, planner.cards.size)
        assertEquals(R.string.route_start_needs_location, planner.startBlocker)
        planner.swap()
        source.asked.last().show(RouteKind.FASTEST)
        assertNull(planner.startBlocker)
    }

    @Test fun noPlanWithoutBothEnds() {
        val planner = planner()
        planner.swap()
        planner.setOptions(TripOptions(tollsAllowed = false, highwaysAllowed = true))
        assertTrue(source.asked.isEmpty())
        assertFalse(planner.computing)
        assertNotNull(planner.startBlocker)
        planner.setEnd(Field.FROM, station)
        assertEquals(1, source.asked.size)
    }

    @Test fun selectionSurvivesNewCards() {
        val planner = planned()
        val asked = source.asked.single()
        asked.show(RouteKind.FASTEST, RouteKind.ECO)
        assertEquals("the first until the user picks", 0, planner.selected)
        planner.select(1)
        asked.show(RouteKind.FASTEST, RouteKind.ECO, RouteKind.SHORTEST)
        assertEquals(1, planner.selected)
        assertEquals(3, planner.cards.size)
        planner.setEnd(Field.TO, square)
        assertEquals("other routes, other choice", 0, planner.selected)
    }

    @Test fun withoutPermissionFromIsEmpty() {
        assertNull(planner(permitted = false).from)
        assertEquals(RouteEnd.MyLocation, planner(permitted = true).from)
        simulated = here
        assertEquals("a simulated drive needs none", RouteEnd.MyLocation, planner(permitted = false).from)
    }

    @Test fun aPermissionGrantedLaterFillsAnEmptyStart() {
        val planner = planner(permitted = false).apply { setEnd(Field.TO, station) }
        planner.look()
        assertNull(planner.from)
        allowed = true
        planner.look()
        assertEquals(RouteEnd.MyLocation to station, ends(planner))
        assertEquals("plans", 1, source.asked.size)
        planner.look()
        assertEquals("once", 1, source.asked.size)
    }

    @Test fun aPermissionGrantedLaterChangesNoEndThatIsSet() {
        val picked = planner(permitted = false).apply { setEnd(Field.FROM, square) }
        allowed = true
        picked.look()
        assertEquals(square to null, ends(picked))

        val back = planner(permitted = false).apply { setEnd(Field.TO, RouteEnd.MyLocation) }
        allowed = true
        back.look()
        assertEquals("never both ends", null to RouteEnd.MyLocation, ends(back))
    }

    /** The user emptied it, by a swap: it stays so. */
    @Test fun anEmptyStartStaysEmptyWithThePermissionHeldAllAlong() {
        val planner = planner().apply { setEnd(Field.FROM, station) }
        planner.swap()
        planner.look()
        assertEquals(null to station, ends(planner))
    }

    @Test fun myLocationWithoutAFixWaitsForIt() {
        position = null
        val planner = planner(permitted = false).apply { setEnd(Field.TO, station) }
        allowed = true
        planner.setEnd(Field.FROM, RouteEnd.MyLocation)
        assertTrue(planner.waiting)
        position = here
        planner.look()
        assertEquals(here, source.asked.single().from)
    }

    @Test fun nothingChangesWhileTheTripStarts() {
        val planner = planned()
        val asked = source.asked.single()
        asked.show(RouteKind.FASTEST, RouteKind.ECO)
        planner.select(1)
        val started = CompletableDeferred<Int?>()
        var on: Pair<RoutePlan, UInt>? = null
        var answer: Int? = null
        CoroutineScope(Dispatchers.Unconfined).launch {
            answer = planner.start { plan, card ->
                on = plan to card
                started.await()
            }
        }
        assertEquals(asked.plan to 1u, on)
        planner.setOptions(TripOptions(tollsAllowed = false, highwaysAllowed = true))
        planner.swap()
        planner.setEnd(Field.TO, square)
        planner.select(0)
        assertTrue("the toll choice stays the route's", source.current.tollsAllowed)
        assertTrue(planner.options.tollsAllowed)
        assertEquals(RouteEnd.MyLocation to station, ends(planner))
        assertEquals(1, planner.selected)
        assertEquals(1, source.asked.size)

        started.complete(R.string.nav_err_failed)
        assertEquals(R.string.nav_err_failed, answer)
        planner.swap()
        assertEquals("it did not start: free again", station to RouteEnd.MyLocation, ends(planner))
    }

    @Test fun aCancelledStartFreesTheSelector() {
        val planner = planned()
        source.asked.single().show(RouteKind.FASTEST)
        val job = CoroutineScope(Dispatchers.Unconfined).launch { planner.start { _, _ -> awaitCancellation() } }
        job.cancel()
        planner.swap()
        assertEquals(station to RouteEnd.MyLocation, ends(planner))
    }

    @Test fun withoutAPlanNothingStarts() = runBlocking {
        assertEquals(R.string.nav_err_superseded, planned().start { _, _ -> throw AssertionError("no plan") })
    }

    @Test fun theRoutesAreFittedAgainWhenTheSheetChanges() {
        val planner = planned()
        assertNull("no card yet", planner.fitKey(showsOptions = false))
        source.asked.single().show(RouteKind.FASTEST)
        val first = planner.fitKey(showsOptions = false)
        assertNotNull(first)
        source.asked.single().show(RouteKind.FASTEST, RouteKind.ECO)
        planner.select(1)
        assertEquals("more cards, or another one: the map stays", first, planner.fitKey(showsOptions = false))
        source.asked.single().show(RouteKind.FASTEST, RouteKind.ECO, done = true)
        val all = planner.fitKey(showsOptions = false)
        assertNotEquals("all there", first, all)
        assertNotEquals("the options open", all, planner.fitKey(showsOptions = true))
        assertEquals("and close", all, planner.fitKey(showsOptions = false))
    }

    /** Opening a field's search and going Back changes no end. */
    @Test fun theFitSurvivesTheSearchOfAField() {
        val planner = planned()
        assertFalse("no card yet", planner.wantsFit(touches = 3))
        source.asked.single().show(RouteKind.FASTEST)
        assertTrue(planner.wantsFit(touches = 3))
        val selector = Screen.Routes(planner, Screen.Browsing)
        val search = Screen.Searching(SearchState(here), SearchTarget.TripEnd(selector, Field.FROM))
        val back = (search.back() as Screen.Routes).planner
        assertFalse("the user has moved the map", back.wantsFit(touches = 4))
        back.setEnd(Field.TO, square)
        source.asked.last().show(RouteKind.FASTEST)
        assertTrue("other routes", back.wantsFit(touches = 4))
    }

    @Test fun failedPlanShowsItsReason() {
        val planner = planned()
        source.asked[0].show(RouteKind.FASTEST, done = true)
        source.asked[0].reason.complete(null)
        assertEquals(1, planner.cards.size)
        assertFalse(planner.computing)
        planner.setEnd(Field.TO, square)
        assertTrue(planner.computing)
        source.asked[1].reason.complete(R.string.nav_err_destination)
        assertEquals(R.string.nav_err_destination, planner.message)
        assertFalse(planner.computing)
        assertTrue("the older cards do not come back", planner.cards.isEmpty())
        assertNull(planner.plan)
        planner.setEnd(Field.TO, station)
        assertNull("a new plan, no reason yet", planner.message)
    }

    @Test fun noRouteBlamesTheOptions() {
        val planner = planned()
        source.asked.last().reason.complete(R.string.nav_err_no_route)
        assertEquals(R.string.nav_err_no_route, planner.message)
        for (options in listOf(TripOptions(false, true), TripOptions(true, false))) {
            planner.setOptions(options)
            source.asked.last().reason.complete(R.string.nav_err_no_route)
            assertEquals(R.string.route_none_with_options, planner.message)
        }
    }

    @Test fun aReplacedPlanIsNoError() {
        val planner = planned()
        source.asked[0].show(RouteKind.FASTEST)
        source.asked[0].reason.complete(R.string.nav_err_superseded)
        assertNull(planner.message)
        assertNull("it was freed", planner.plan)
        assertFalse(planner.computing)
    }

    @Test fun waitsForAPosition() {
        position = null
        val planner = planned()
        assertTrue(planner.waiting)
        assertEquals(R.string.drive_waiting, planner.message)
        planner.look()
        assertTrue(source.asked.isEmpty())
        position = here
        planner.look()
        planner.look()
        assertEquals("once", 1, source.asked.size)
        assertFalse(planner.waiting)
        assertNull(planner.message)
    }

    @Test fun aSimulatedDriveStartsWhereItIsTold() {
        simulated = GeoPoint(1.0, 2.0)
        position = null
        planned()
        assertEquals(simulated, source.asked.single().from)
    }

    /** A trip from the position to itself is none: the other end moves over. */
    @Test fun myLocationIsNeverBothEnds() {
        val planner = planned()
        planner.setEnd(Field.TO, RouteEnd.MyLocation)
        assertEquals(station to RouteEnd.MyLocation, ends(planner))
        planner.setEnd(Field.FROM, RouteEnd.MyLocation)
        assertEquals(RouteEnd.MyLocation to station, ends(planner))
    }

    @Test fun aLongPressFillsTheEmptyFieldElseTo() {
        assertEquals(Field.TO, planner().freeField)
        assertEquals(Field.TO, planned().freeField)
        assertEquals("where to first", Field.TO, planner(permitted = false).freeField)
        assertEquals(Field.FROM, planner(permitted = false).apply { setEnd(Field.TO, station) }.freeField)
    }

    @Test fun nothingComesAfterClose() {
        val planner = planned()
        val asked = source.asked.single()
        asked.show(RouteKind.FASTEST)
        planner.close()
        assertTrue(asked.cancelled)
        assertNull(planner.plan)
        asked.show(RouteKind.FASTEST, done = true)
        assertTrue(planner.cards.isEmpty())
    }

    @Test fun nothingPrintsAnEnd() {
        val planner = planned()
        for (text in listOf(planner, station, planner.from, planner.to).map { it.toString() }) {
            for (secret in listOf("Gare", "45.1", "3.1")) assertFalse(text.contains(secret))
        }
    }
}

class RouteFitTest {
    private val fit = RouteFit()
    private val plan = Any()

    @Test fun fitsAgainUnlessTheMapWasTouched() {
        assertTrue("the first card", fit.wants(plan, touches = 3))
        assertTrue("all cards", fit.wants(plan, touches = 3))
        assertFalse("the user has moved the map", fit.wants(plan, touches = 4))
    }

    @Test fun anotherPlanFitsAnew() {
        assertTrue(fit.wants(plan, touches = 3))
        assertTrue(fit.wants(Any(), touches = 5))
        assertTrue(fit.wants(Any(), touches = 5))
    }
}
