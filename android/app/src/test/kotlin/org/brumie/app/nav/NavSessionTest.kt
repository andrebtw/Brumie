// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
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
import org.brumie.ffi.PlaceIcon
import org.brumie.ffi.PlanState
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
    var routes: () -> RoutePlan = { throw NavException.NotAvailable() }
    var searchable = true
    var tripOptions = TripOptions(tollsAllowed = true, highwaysAllowed = true)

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
    override fun hasSearch() = call { searchable }
    override fun search(query: String, near: GeoPoint, max: UInt): SearchAnswer = call {
        this.near = near
        assertEquals(20u, max)
        SearchAnswer(listOf(searchHit(HitKind.PLACE, query, place = near)), null)
    }
    override fun placesInCategory(category: UShort, near: GeoPoint, max: UInt): List<SearchHit> = call {
        this.near = near
        assertEquals(100u, max)
        listOf(searchHit(HitKind.PLACE, "$category", place = near))
    }
    override fun describe(label: MapLabel, near: GeoPoint) = call {
        this.near = near
        searchHit(HitKind.PLACE, label.text, place = label.place)
    }
    override fun point(at: GeoPoint, near: GeoPoint) = call {
        this.near = near
        searchHit(HitKind.POINT, place = at)
    }
    override fun options() = call { tripOptions }
    override fun setOptions(o: TripOptions) = call { tripOptions = o }
    override fun planRoutes(from: GeoPoint?, to: GeoPoint): RoutePlan = call { routes() }
    override fun shutdown() = call { events += "shutdown"; Unit }
    override fun simCycleGps(): SimGps = call { throw NavException.NotAvailable() }
    override fun simSetTimeSpeed(speed: UInt) = call { throw NavException.NotAvailable() }
    override fun simWrongTurn(): Boolean = call { throw NavException.NotAvailable() }
    override fun snapshot(): TripSnapshot? = call { null }
    override fun startTrip(route: PlannedRoute, simulated: Boolean) =
        call { events += "startTrip $simulated"; Unit }
    override fun toggleTolls() = call { events += "toggleTolls"; true }
}

private fun state(version: Int, done: Boolean) = PlanState(version.toUInt(), done, emptyList())

/** A plan that answers [answers] in turn, then blocks until it is cancelled. */
private class FakePlan(vararg answers: PlanState) : RoutePlan(NoHandle) {
    private val answers = ArrayDeque(answers.toList())
    val seen = mutableListOf<UInt>()
    val waiting = CountDownLatch(1)
    private val ended = CountDownLatch(1)
    var cancels = 0
    var closes = 0
    var failure: Exception? = null
    var card: PlannedRoute? = PlannedRoute(NoHandle)

    /** Holds the next [waitChange] until counted down. */
    var gate: CountDownLatch? = null
    val entered = CountDownLatch(1)

    override fun waitChange(seen: UInt): PlanState {
        this.seen += seen
        entered.countDown()
        gate?.let { check(it.await(10, TimeUnit.SECONDS)) { "never released" } }
        answers.removeFirstOrNull()?.let { return it }
        failure?.let { throw it }
        waiting.countDown()
        check(ended.await(10, TimeUnit.SECONDS)) { "never cancelled" }
        throw NavException.Superseded()
    }

    override fun cancel() {
        cancels++
        ended.countDown()
    }

    override fun close() { closes++ }

    /** As a plan the session already freed. */
    var destroyed = false

    override fun route(card: UInt): PlannedRoute? {
        check(!destroyed) { "destroyed" }
        return this.card
    }
}

/** A caller's thread that runs nothing until told: its coroutines resume when the test says. */
private class Held : CoroutineDispatcher() {
    private val queue = LinkedBlockingQueue<Runnable>()

    private var free = false

    @Synchronized
    override fun dispatch(context: CoroutineContext, block: Runnable) {
        if (free) Dispatchers.Default.dispatch(context, block) else queue.put(block)
    }

    /** Runs everything from now on, so that a test that fails here ends. */
    @Synchronized
    fun letGo() {
        free = true
        while (true) Dispatchers.Default.dispatch(Dispatchers.Default, queue.poll() ?: break)
    }

    /** Runs the next resumption, waiting for it to be queued. */
    fun runOne() = checkNotNull(queue.poll(10, TimeUnit.SECONDS)) { "nothing to run" }.run()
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
        assertEquals(emptyList<SearchHit>(), session.search("a", center).hits)
        assertEquals(R.string.nav_err_closed, session.go(center, center, true))
        assertEquals(R.string.nav_err_closed, session.plan(center, center) { _, _ -> })
        assertEquals(R.string.nav_err_closed, session.start(FakePlan(), 0u, true))
        assertEquals(emptyList<SearchHit>(), session.category(8u, center))
        assertNull(session.point(center, center))
        assertFalse(session.hasSearch)
        session.setOptions(TripOptions(false, false))
        assertEquals(TripOptions(true, true), session.options())
        assertEquals(listOf("stopGps", "detachMap", "shutdown", "free"), nav.events)
    }

    /** Freed on the main thread while a call is on its way in the background. */
    @Test fun freedBetweenTheCheckAndTheCall() = runBlocking {
        nav.freed = true
        assertEquals(emptyList<SearchHit>(), session.search("a", center).hits)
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
        assertEquals(emptyList<SearchHit>(), session.search("a", center).hits)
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
        assertEquals(emptyList<SearchHit>(), session.search("  ", center).hits)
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

    /** Another choice of options may have a route: the sheet says so, as the route selector. */
    @Test fun goBlamesTheOptionsForNoRoute() = runBlocking {
        nav.plan = { throw NavException.NoRoute() }
        for (options in listOf(TripOptions(false, true), TripOptions(true, false), TripOptions(false, false))) {
            session.setOptions(options)
            assertEquals(R.string.route_none_with_options, session.go(null, center, false))
        }
        nav.plan = { throw NavException.NoRoadNearDestination() }
        assertEquals(R.string.nav_err_destination, session.go(null, center, false))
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

    private val label = MapLabel(false, false, PlaceIcon.OTHER, "Poste", GeoPoint(5.0, 6.0), null)

    @Test fun browsingCallsUseTheSameReference() = runBlocking {
        assertEquals("8", session.category(8u, center).single().name)
        assertEquals(center, nav.near)
        assertEquals("Poste", session.describe(label, center)?.name)
        assertEquals(HitKind.POINT, session.point(label.place, center)?.kind)
        session.onFix(fix)
        nav.position = true
        for (call in listOf<suspend () -> Unit>(
            { session.category(8u, center) },
            { session.describe(label, center) },
            { session.point(label.place, center) },
        )) {
            nav.near = null
            call()
            assertEquals(GeoPoint(3.0, 4.0), nav.near)
        }
    }

    @Test fun optionsGoToTheNavigator() {
        session.setOptions(TripOptions(tollsAllowed = false, highwaysAllowed = true))
        assertEquals(TripOptions(tollsAllowed = false, highwaysAllowed = true), session.options())
    }

    @Test fun noSearchShowsWhy() {
        assertTrue(session.hasSearch)
        assertNull(session.searchMessage)
        nav.searchable = false
        assertFalse(session.hasSearch)
        assertEquals(R.string.search_no_index, session.searchMessage)
        session.close({}, {})
        assertNull("a closed pack is not a pack without search", session.searchMessage)
    }

    @Test fun theReferenceIsThePositionElseTheMapCenter() {
        assertEquals(center, session.reference(center))
        nav.position = true
        session.onFix(fix)
        assertEquals(GeoPoint(3.0, 4.0), session.reference(center))
        now += 30_001
        assertEquals(center, session.reference(center))
    }

    /** A done plan answers at once whatever was seen: the loop must stop there. */
    @Test fun planStopsWhenDoneAndStaysUsable() = runBlocking {
        val plan = FakePlan(state(1, done = false), state(2, done = true), state(2, done = true))
        nav.routes = { plan }
        val states = mutableListOf<PlanState>()
        assertNull(session.plan(center, center) { s, p -> states += s; assertTrue(p === plan) })
        assertEquals(listOf(state(1, false), state(2, true)), states)
        assertEquals(listOf(0u, 1u), plan.seen)
        assertEquals("kept for Start", 0, plan.cancels + plan.closes)
        assertNull(session.start(plan, 0u, true))
        assertEquals(listOf("startTrip true"), nav.events)
        close()
        close()
        assertEquals(1, plan.cancels)
        assertEquals(1, plan.closes)
    }

    @Test fun aNewPlanFreesTheLastOne() = runBlocking {
        val first = FakePlan(state(1, done = true))
        val second = FakePlan(state(1, done = true))
        nav.routes = { first }
        session.plan(center, center) { _, _ -> }
        nav.routes = { second }
        session.plan(center, center) { _, _ -> }
        assertEquals(1, first.cancels)
        assertEquals(1, first.closes)
        assertEquals(0, second.cancels + second.closes)
        close()
        assertEquals(1, first.closes)
        assertEquals(1, second.closes)
    }

    @Test fun planCancelsWhenItsJobIsCancelled() = runBlocking {
        val plan = FakePlan(state(1, done = false))
        nav.routes = { plan }
        val states = mutableListOf<PlanState>()
        val job = launch { session.plan(center, center) { s, _ -> states += s } }
        withContext(Dispatchers.IO) { assertTrue(plan.waiting.await(10, TimeUnit.SECONDS)) }
        job.cancel()
        job.join()
        close()
        assertEquals(1, plan.cancels)
        assertEquals(1, plan.closes)
        assertEquals(listOf(state(1, false)), states)
    }

    /** One background thread: the wait for cards must not hold it. */
    @Test fun aWaitingPlanBlocksNoOtherCall() = runBlocking {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { one ->
            val session = NavSession(nav, background = one, clock = { now }) {}
            val plan = FakePlan()
            nav.routes = { plan }
            val job = launch { session.plan(center, center) { _, _ -> } }
            withContext(Dispatchers.IO) { assertTrue(plan.waiting.await(10, TimeUnit.SECONDS)) }
            assertEquals(1, withTimeout(5_000) { session.search("a", center) }.hits.size)
            job.cancel()
            job.join()
            assertEquals(1, plan.closes)
        }
    }

    @Test fun planSaysWhyItFailed() = runBlocking {
        nav.routes = { throw NavException.NoRouting() }
        assertEquals(R.string.nav_err_no_routing, session.plan(center, center) { _, _ -> })
        for ((error, message) in listOf(
            NavException.NoRoute() to R.string.nav_err_no_route,
            InternalException("panic") to R.string.nav_err_failed,
        )) {
            val plan = FakePlan().apply { failure = error }
            nav.routes = { plan }
            assertEquals(message, session.plan(center, center) { _, _ -> })
            assertEquals(1, plan.cancels)
            assertEquals(1, plan.closes)
        }
    }

    @Test fun planFromAnOldFixAsksForAPosition() = runBlocking {
        session.onFix(fix)
        now += 30_001
        assertEquals(R.string.drive_waiting, session.plan(null, center) { _, _ -> })
    }

    @Test fun startWithoutSuchACardSaysSo() = runBlocking {
        val plan = FakePlan().apply { card = null }
        assertEquals(R.string.nav_err_no_route, session.start(plan, 3u, false))
        assertEquals(emptyList<String>(), nav.events)
    }

    /** Cancelled before the plan reaches the caller: it is freed all the same. */
    @Test fun leavingWhileAPlanIsMadeFreesIt() = runBlocking {
        val making = CountDownLatch(1)
        val answer = CountDownLatch(1)
        val plan = FakePlan()
        nav.routes = {
            making.countDown()
            answer.await(10, TimeUnit.SECONDS)
            plan
        }
        val job = launch { session.plan(center, center) { _, _ -> } }
        withContext(Dispatchers.IO) { assertTrue(making.await(10, TimeUnit.SECONDS)) }
        job.cancel()
        answer.countDown()
        job.join()
        close()
        assertEquals(1, plan.cancels)
        assertEquals(1, plan.closes)
        assertTrue("never waited on", plan.seen.isEmpty())
    }

    @Test fun closingWhileAPlanWaitsFreesItOnce() = runBlocking {
        val plan = FakePlan()
        nav.routes = { plan }
        val answer = async { session.plan(center, center) { _, _ -> } }
        withContext(Dispatchers.IO) { assertTrue(plan.waiting.await(10, TimeUnit.SECONDS)) }
        close()
        assertEquals(R.string.nav_err_superseded, answer.await())
        assertEquals(1, plan.cancels)
        assertEquals(1, plan.closes)
    }

    /**
     * [meanwhile] runs after a state has come back from [FakePlan.waitChange] but before [plan]'s
     * caller, on the test's thread, gets to see it.
     */
    private fun lateState(meanwhile: CoroutineScope.(NavSession) -> Job?) = runBlocking {
        Executors.newSingleThreadExecutor().use { thread ->
            val session = NavSession(nav, clock = { now }, waiting = thread.asCoroutineDispatcher()) {}
            val gate = CountDownLatch(1)
            val plan = FakePlan(state(1, done = true)).apply { this.gate = gate }
            nav.routes = { plan }
            val states = mutableListOf<PlanState>()
            val answer = async { session.plan(center, center) { s, _ -> states += s } }
            withContext(Dispatchers.IO) { assertTrue(plan.entered.await(10, TimeUnit.SECONDS)) }
            gate.countDown()
            // Blocks this thread until the wait has answered and queued the caller's resumption.
            thread.submit {}.get(10, TimeUnit.SECONDS)
            val other = meanwhile(session)
            val reason = answer.await()
            // It waits on [thread] too.
            other?.join()
            assertEquals("no stale state", emptyList<PlanState>(), states)
            assertEquals(1, plan.cancels)
            assertEquals(1, plan.closes)
            reason
        }
    }

    @Test fun aStateArrivingAfterCloseIsDropped() {
        val reason = lateState {
            it.close({}, {})
            null
        }
        assertEquals(R.string.nav_err_closed, reason)
    }

    @Test fun aStateArrivingAfterANewerPlanIsDropped() {
        val newer = FakePlan(state(7, done = true))
        val states = mutableListOf<PlanState>()
        val reason = lateState { session ->
            nav.routes = { newer }
            launch(start = CoroutineStart.UNDISPATCHED) { session.plan(center, center) { s, _ -> states += s } }
        }
        assertEquals(R.string.nav_err_superseded, reason)
        assertEquals(listOf(state(7, done = true)), states)
        assertEquals(0, newer.cancels + newer.closes)
    }

    /** The older call resumes after the newer one has its plan. */
    @Test fun anOlderPlanResumingLateLeavesTheNewerOneAlone() = runBlocking {
        val older = FakePlan(state(1, done = true))
        val newer = FakePlan(state(1, done = false), state(2, done = true))
        val plans = ArrayDeque(listOf(older, newer))
        nav.routes = { plans.removeFirst() }
        val held = Held()
        val olderStates = mutableListOf<PlanState>()
        val olderAnswer = async(held) { session.plan(center, center) { s, _ -> olderStates += s } }
        held.runOne()
        val newerStates = mutableListOf<PlanState>()
        assertNull(session.plan(center, center) { s, _ -> newerStates += s })
        // Only now does the older call hear that its plan was made.
        held.runOne()
        held.letGo()
        assertEquals(R.string.nav_err_superseded, olderAnswer.await())
        assertEquals(emptyList<PlanState>(), olderStates)
        assertEquals(listOf(state(1, false), state(2, true)), newerStates)
        assertEquals(1, older.cancels)
        assertEquals(1, older.closes)
        assertEquals(0, newer.cancels + newer.closes)
    }

    /** The newest request must be the last one the navigator sees: it keeps only that one. */
    @Test fun plansReachTheNavigatorInTheOrderAsked() = runBlocking {
        val firstIn = CountDownLatch(1)
        val firstOut = CountDownLatch(1)
        val secondIn = CountDownLatch(1)
        val plans = listOf(FakePlan(state(1, done = true)), FakePlan(state(1, done = true)))
        val asked = AtomicInteger()
        nav.routes = {
            val n = asked.getAndIncrement()
            if (n == 0) {
                firstIn.countDown()
                firstOut.await(10, TimeUnit.SECONDS)
            } else {
                secondIn.countDown()
            }
            plans[n]
        }
        val first = async { session.plan(center, center) { _, _ -> } }
        withContext(Dispatchers.IO) { assertTrue(firstIn.await(10, TimeUnit.SECONDS)) }
        val second = async { session.plan(center, center) { _, _ -> } }
        withContext(Dispatchers.IO) {
            assertFalse("overtook the first", secondIn.await(300, TimeUnit.MILLISECONDS))
        }
        firstOut.countDown()
        assertEquals(R.string.nav_err_superseded, first.await())
        assertNull(second.await())
    }

    @Test fun startingAReplacedPlanSaysSo() = runBlocking {
        val plan = FakePlan().apply { destroyed = true }
        assertEquals(R.string.nav_err_superseded, session.start(plan, 0u, false))
        close()
        assertEquals(R.string.nav_err_closed, session.start(plan, 0u, false))
    }
}
