// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.brumie.app.R
import org.brumie.app.search.searchHit
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.GpsFix
import org.brumie.ffi.HitKind
import org.brumie.ffi.InternalException
import org.brumie.ffi.MapLabel
import org.brumie.ffi.NavException
import org.brumie.ffi.NavigatorInterface
import org.brumie.ffi.NoHandle
import org.brumie.ffi.PlannedRoute
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.SearchAnswer
import org.brumie.ffi.SearchHit
import org.brumie.ffi.SimGps
import org.brumie.ffi.TripOptions
import org.brumie.ffi.TripSnapshot
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

private class FakeNavigator : NavigatorInterface {
    val events = mutableListOf<String>()
    var position = false
    var near: GeoPoint? = null
    var plan: () -> PlannedRoute = { PlannedRoute(NoHandle) }

    /** The handle was freed: UniFFI's objects throw this on every call. */
    var freed = false

    /** Thrown by every call but [endTrip]. */
    var failure: Exception? = null

    private fun <T> call(block: () -> T): T {
        if (freed) throw IllegalStateException("destroyed")
        failure?.let { throw it }
        return block()
    }

    override fun endTrip() { events += "endTrip" }
    override fun hasPosition() = call { position }
    override fun hasRouting() = call { true }
    override fun onFix(fix: GpsFix) = call { events += "onFix"; Unit }
    override fun planFastest(from: GeoPoint?, to: GeoPoint) = call { plan() }
    override fun hasSearch() = call { true }
    override fun search(query: String, near: GeoPoint, max: UInt): SearchAnswer = call {
        this.near = near
        assertEquals(20u, max)
        SearchAnswer(listOf(searchHit(HitKind.PLACE, query, place = near)), null)
    }
    override fun placesInCategory(category: UShort, near: GeoPoint, max: UInt): List<SearchHit> =
        call { emptyList() }
    override fun describe(label: MapLabel, near: GeoPoint) =
        call { searchHit(HitKind.PLACE, label.text, place = label.place) }
    override fun point(at: GeoPoint, near: GeoPoint) = call { searchHit(HitKind.POINT, place = at) }
    override fun options() = call { TripOptions(tollsAllowed = true, highwaysAllowed = true) }
    override fun setOptions(o: TripOptions) = call { }
    override fun planRoutes(from: GeoPoint?, to: GeoPoint): RoutePlan = call { throw NavException.NotAvailable() }
    override fun shutdown() = call { events += "shutdown"; Unit }
    override fun simCycleGps(): SimGps = call { throw NavException.NotAvailable() }
    override fun simSetTimeSpeed(speed: UInt) = call { throw NavException.NotAvailable() }
    override fun simWrongTurn(): Boolean = call { throw NavException.NotAvailable() }
    override fun snapshot(): TripSnapshot? = call { null }
    override fun startTrip(route: PlannedRoute, simulated: Boolean) =
        call { events += "startTrip $simulated"; Unit }
    override fun toggleTolls() = call { events += "toggleTolls"; true }
}

class NavSessionTest {
    private val nav = FakeNavigator()
    private var now = 1_000_000L
    private val session = NavSession(nav, clock = { now }) { nav.events += "free"; nav.freed = true }
    private val center = GeoPoint(1.0, 2.0)
    private val fix = GpsFix(3.0, 4.0, null, null, null)

    private fun close() = session.close({ nav.events += "stopGps" }, { nav.events += "detachMap" })

    @Test fun closesInOrderAndOnce() {
        close()
        close()
        assertEquals(listOf("stopGps", "detachMap", "shutdown", "free"), nav.events)
    }

    @Test fun nothingReachesAFreedNavigator() = runBlocking {
        close()
        session.onFix(fix)
        session.endTrip()
        session.toggleTolls()
        session.simWrongTurn()
        assertNull(session.snapshot())
        assertFalse(session.hasPosition())
        assertEquals(emptyList<SearchHit>(), session.search("a", center))
        assertEquals(R.string.nav_err_closed, session.go(center, center, true))
        assertEquals(listOf("stopGps", "detachMap", "shutdown", "free"), nav.events)
    }

    /** Freed on the main thread while a call is on its way in the background. */
    @Test fun freedBetweenTheCheckAndTheCall() = runBlocking {
        nav.freed = true
        assertEquals(emptyList<SearchHit>(), session.search("a", center))
        assertEquals(R.string.nav_err_closed, session.go(null, center, false))
        assertNull(session.snapshot())
    }

    /** A Rust panic must not reach the thread's handler, which logs its message. */
    @Test fun panicsNeverEscape() = runBlocking {
        nav.failure = InternalException("panic")
        session.onFix(fix)
        session.toggleTolls()
        session.simSetTimeSpeed(2u)
        session.simCycleGps()
        session.simWrongTurn()
        assertFalse(session.hasPosition())
        assertEquals(emptyList<SearchHit>(), session.search("a", center))
        assertEquals(emptyList<String>(), nav.events)
        close()
        assertEquals(listOf("stopGps", "detachMap", "free"), nav.events)
    }

    /** The screen goes back to browsing: no trip may go on unseen. */
    @Test fun unreadableTripEnds() {
        nav.failure = InternalException("panic")
        assertNull(session.snapshot())
        assertEquals(listOf("endTrip"), nav.events)
    }

    @Test fun cancellationIsNotSwallowed() {
        nav.failure = CancellationException("cancelled")
        assertThrows(CancellationException::class.java) { session.snapshot() }
        assertThrows(CancellationException::class.java) { session.toggleTolls() }
    }

    @Test fun searchesNearTheFixElseTheMapCenter() = runBlocking {
        session.search("a", center)
        assertEquals(center, nav.near)
        session.onFix(fix)
        // The navigator says the fix is too old.
        session.search("a", center)
        assertEquals(center, nav.near)
        nav.position = true
        session.search("a", center)
        assertEquals(GeoPoint(3.0, 4.0), nav.near)
    }

    /** The navigator's own clock stops while the phone sleeps: it still says the fix is fresh. */
    @Test fun aFixFromBeforeASleepIsNoPosition() = runBlocking {
        nav.position = true
        session.onFix(fix)
        now += 30_000
        assertTrue(session.hasPosition())
        now += 1
        assertFalse(session.hasPosition())
        session.search("a", center)
        assertEquals(center, nav.near)
        assertEquals(R.string.drive_waiting, session.go(null, center, false))
        assertEquals("no trip", listOf("onFix"), nav.events)
        // A simulated drive starts from the map: it needs no position.
        assertNull(session.go(center, center, true))
        session.onFix(fix)
        assertTrue(session.hasPosition())
        assertNull(session.go(null, center, false))
    }

    @Test fun blankQueryFindsNothing() = runBlocking {
        assertEquals(emptyList<SearchHit>(), session.search("  ", center))
        assertNull(nav.near)
    }

    @Test fun goStartsTheTrip() = runBlocking {
        assertNull(session.go(center, center, true))
        assertEquals(listOf("startTrip true"), nav.events)
    }

    @Test fun goSaysWhyItCannot() = runBlocking {
        val reasons = mapOf(
            NavException.NoRouting() to R.string.nav_err_no_routing,
            NavException.NoPosition() to R.string.drive_waiting,
            NavException.NoRoadNearOrigin() to R.string.nav_err_origin,
            NavException.NoRoadNearDestination() to R.string.nav_err_destination,
            NavException.NoRoute() to R.string.nav_err_no_route,
            NavException.Superseded() to R.string.nav_err_superseded,
            NavException.Closed() to R.string.nav_err_closed,
            NavException.NotAvailable() to R.string.nav_err_not_available,
            InternalException("panic") to R.string.nav_err_failed,
        )
        for ((error, message) in reasons) {
            nav.plan = { throw error }
            assertEquals(message, session.go(null, center, false))
        }
        assertEquals(emptyList<String>(), nav.events)
    }

    /** Back while the route is computed: the finished plan starts nothing. */
    @Test fun leavingWhilePlanningStartsNoTrip() = runBlocking {
        val planning = CountDownLatch(1)
        val answer = CountDownLatch(1)
        nav.plan = {
            planning.countDown()
            answer.await(10, TimeUnit.SECONDS)
            PlannedRoute(NoHandle)
        }
        val go = launch { session.go(null, center, false) }
        withContext(Dispatchers.IO) { assertTrue(planning.await(10, TimeUnit.SECONDS)) }
        go.cancel()
        answer.countDown()
        go.join()
        assertEquals(emptyList<String>(), nav.events)
    }

    /** The pack changes while the route is computed. */
    @Test fun closingWhilePlanningAnswersClosed() = runBlocking {
        val planning = CountDownLatch(1)
        val answer = CountDownLatch(1)
        nav.plan = {
            planning.countDown()
            answer.await(10, TimeUnit.SECONDS)
            throw NavException.Closed()
        }
        val go = async { session.go(null, center, false) }
        withContext(Dispatchers.IO) { assertTrue(planning.await(10, TimeUnit.SECONDS)) }
        close()
        answer.countDown()
        assertEquals(R.string.nav_err_closed, go.await())
    }
}
