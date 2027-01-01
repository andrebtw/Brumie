// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import android.os.SystemClock
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withContext
import org.brumie.app.R
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.GpsFix
import org.brumie.ffi.InternalException
import org.brumie.ffi.MapLabel
import org.brumie.ffi.NavException
import org.brumie.ffi.NavigatorInterface
import org.brumie.ffi.PlanState
import org.brumie.ffi.PlannedRoute
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.SearchAnswer
import org.brumie.ffi.SearchHit
import org.brumie.ffi.TripOptions
import org.brumie.ffi.TripSnapshot

/** Most rows a search shows. */
private const val MAX_HITS = 20u

/** Most places a category shows: the map pins no more (`MAX_PINS`). */
internal const val MAX_CATEGORY_HITS = 100u

/**
 * An older fix is no position. As the navigator's own limit (`STALE_FIX_S`), whose clock stops
 * while the phone sleeps.
 */
private const val MAX_FIX_AGE_MS = 30_000L

/**
 * The navigator of one open pack, safe to call until and after the pack is closed.
 *
 * Main thread, except [onFix] (the GPS thread). Calls that search or plan do their blocking part
 * on [background]; [plan] waits for its routes on [waiting]. UniFFI keeps a navigator alive while
 * a call runs in it, and refuses a call made after it was freed with an [IllegalStateException]:
 * here that reads as "closed".
 *
 * The latest fix is kept in memory only, as the search reference. Nothing here is logged.
 */
class NavSession(
    private val navigator: NavigatorInterface,
    private val background: CoroutineDispatcher = Dispatchers.Default,
    /** Milliseconds since boot, sleep included. */
    private val clock: () -> Long = SystemClock::elapsedRealtime,
    /** Where a thread may sit blocked for as long as a route search takes. */
    private val waiting: CoroutineDispatcher = Dispatchers.IO,
    private val free: () -> Unit,
) : RouteSource {
    @Volatile
    private var closed = false

    @Volatile
    private var lastFix: TimedFix? = null

    private class TimedFix(val fix: GpsFix, val atMs: Long)

    /** The plan of the last [plan], kept open for [start] and the map. Main thread. */
    private var lastPlan: RoutePlan? = null

    /** Counts the [plan] calls: only the latest one still speaks. Main thread. */
    private var planRequest = 0

    /** One at a time, first come first: the navigator keeps the plan asked for last. */
    private val planning = background.limitedParallelism(1)

    fun onFix(fix: GpsFix) = call(Unit) {
        lastFix = TimedFix(fix, clock())
        navigator.onFix(fix)
    }

    /** A fix recent enough to start from. */
    fun hasPosition(): Boolean = call(false) { !fixIsOld() && navigator.hasPosition() }

    /** There is a fix, but too old to be where the car is. */
    private fun fixIsOld(): Boolean = lastFix?.let { clock() - it.atMs > MAX_FIX_AGE_MS } == true

    /** False when the pack has no search index this version can read. */
    val hasSearch: Boolean get() = call(false) { navigator.hasSearch() }

    /** Why a search finds nothing on this pack; null when it can search, and once closed. */
    val searchMessage: Int? get() = if (closed || hasSearch) null else R.string.search_no_index

    /** Places matching [query], near the position if there is one, else near [center]. */
    suspend fun search(query: String, center: GeoPoint): SearchAnswer {
        val nothing = SearchAnswer(emptyList(), null)
        if (query.isBlank()) return nothing
        return near(center, nothing) { navigator.search(query, it, MAX_HITS) }
    }

    /** The places of category [id] nearest to the position, else to [center]. */
    suspend fun category(id: UShort, center: GeoPoint): List<SearchHit> =
        near(center, emptyList()) { navigator.placesInCategory(id, it, MAX_CATEGORY_HITS) }

    /** The place of a label tapped on the map; null once closed. */
    suspend fun describe(label: MapLabel, center: GeoPoint): SearchHit? =
        near(center, null) { navigator.describe(label, it) }

    /** A point picked on the map; null once closed. */
    suspend fun point(at: GeoPoint, center: GeoPoint): SearchHit? =
        near(center, null) { navigator.point(at, it) }

    /** Where distances are measured from: the position if there is one, else [center]. */
    fun reference(center: GeoPoint): GeoPoint = position() ?: center

    /** Where the phone is; null without a recent fix. */
    fun position(): GeoPoint? =
        lastFix?.fix?.takeIf { hasPosition() }?.let { GeoPoint(it.lon, it.lat) }

    /** [block] on [background], with the [reference]. */
    private suspend fun <T> near(center: GeoPoint, otherwise: T, block: (GeoPoint) -> T): T =
        withContext(background) {
            val near = reference(center)
            call(otherwise) { block(near) }
        }

    /** What the next routes may use. */
    override fun options(): TripOptions =
        call(TripOptions(tollsAllowed = true, highwaysAllowed = true)) { navigator.options() }

    override fun setOptions(o: TripOptions) = call(Unit) { navigator.setOptions(o) }

    /**
     * Plans the routes from [from] (null: the position) to [to] and hands every state of the
     * plan to [onState], on the caller's thread, until no more cards come. Null then, else the
     * string resource of the reason the plan failed.
     *
     * A finished plan stays usable, for [start] and the map, until the next [plan] or [close]
     * frees it: the caller does not. One that fails or whose caller is cancelled is freed here.
     *
     * Once a newer [plan] was asked for or the session closed, [onState] is not called again:
     * a state may arrive late, its plan already freed.
     */
    override suspend fun plan(from: GeoPoint?, to: GeoPoint, onState: (PlanState, RoutePlan) -> Unit): Int? {
        if (closed) return R.string.nav_err_closed
        if (from == null && fixIsOld()) return R.string.drive_waiting
        // [made] until the session owns it, as [mine].
        var made: RoutePlan? = null
        var mine: RoutePlan? = null
        var done = false
        val request = ++planRequest
        return try {
            withContext(planning) { made = navigator.planRoutes(from, to) }
            outdated(request)?.let { return it }
            val plan = checkNotNull(made)
            freePlan()
            lastPlan = plan
            mine = plan
            made = null
            var seen = 0u
            do {
                val state = waitChange(plan, seen)
                outdated(request)?.let { return it }
                onState(state, plan)
                seen = state.version
                // A finished plan answers at once whatever was seen.
            } while (!state.done)
            done = true
            null
        } catch (e: NavException) {
            e.messageRes()
        } catch (_: InternalException) {
            R.string.nav_err_failed
        } catch (e: CancellationException) {
            throw e
        } catch (_: IllegalStateException) {
            // The navigator or the plan was freed: by [close], or by a newer plan.
            if (closed) R.string.nav_err_closed else R.string.nav_err_superseded
        } finally {
            // Cancelled while it was made: nobody else holds it.
            made?.let { free(it) }
            // Failed. A newer plan or [close] may have freed it already.
            if (!done && mine != null && mine === lastPlan) freePlan()
        }
    }

    /** Why the [plan] call numbered [request] has nothing more to say; null while it has. */
    private fun outdated(request: Int): Int? = when {
        closed -> R.string.nav_err_closed
        request != planRequest -> R.string.nav_err_superseded
        else -> null
    }

    /** [RoutePlan.waitChange], which blocks: cancelling the caller ends it through [freePlan]. */
    private suspend fun waitChange(plan: RoutePlan, seen: UInt): PlanState = coroutineScope {
        val answer = async(waiting) { plan.waitChange(seen) }
        try {
            answer.await()
        } catch (e: CancellationException) {
            // The scope waits for the blocked call, which this ends.
            if (plan === lastPlan) freePlan()
            throw e
        }
    }

    /**
     * Plans the fastest route from [from] (null: the position) to [to] and starts the trip.
     * Null once the trip runs, else the string resource of the reason it does not. Cancelled
     * while planning, it starts nothing.
     */
    suspend fun go(from: GeoPoint?, to: GeoPoint, simulated: Boolean): Int? {
        if (from == null && fixIsOld()) return R.string.drive_waiting
        val options = options()
        return drive(simulated) { navigator.planFastest(from, to) }?.let { withOptions(it, options) }
    }

    /**
     * Starts the trip on card [card] of [plan]. Answers as [go], but a [plan] that was freed
     * while the session is open was replaced.
     */
    suspend fun start(plan: RoutePlan, card: UInt, simulated: Boolean): Int? {
        val reason = drive(simulated) { plan.route(card) }
        return if (reason == R.string.nav_err_closed && !closed) R.string.nav_err_superseded else reason
    }

    /** Starts the trip on the route [route] gives, on [background]. */
    private suspend fun drive(simulated: Boolean, route: () -> PlannedRoute?): Int? {
        var planned: PlannedRoute? = null
        return try {
            withContext(background) { planned = route() }
            val ready = planned ?: return R.string.nav_err_no_route
            navigator.startTrip(ready, simulated)
            null
        } catch (e: NavException) {
            e.messageRes()
        } catch (_: InternalException) {
            R.string.nav_err_failed
        } catch (e: CancellationException) {
            throw e
        } catch (_: IllegalStateException) {
            R.string.nav_err_closed
        } finally {
            // The trip has its own copy.
            planned?.close()
        }
    }

    /** The running trip. One that cannot be read is ended: it must not go on unseen. */
    fun snapshot(): TripSnapshot? = call(null, onPanic = ::endTrip) { navigator.snapshot() }

    fun endTrip() = call(Unit) { navigator.endTrip() }

    fun toggleTolls() {
        call(false) { navigator.toggleTolls() }
    }

    fun simSetTimeSpeed(speed: UInt) = simulated { navigator.simSetTimeSpeed(speed) }

    fun simCycleGps() = simulated { navigator.simCycleGps() }

    fun simWrongTurn() = simulated { navigator.simWrongTurn() }

    /**
     * Ends the trip and frees the navigator: first [stopGps] and [detachMap], so that neither
     * calls it any more, then a waiting [go] or [plan] is answered, then the handles go.
     */
    fun close(stopGps: () -> Unit, detachMap: () -> Unit) {
        if (closed) return
        closed = true
        stopGps()
        detachMap()
        lastFix = null
        try {
            navigator.shutdown()
        } catch (_: InternalException) {
            // As in [call]. Freeing the navigator stops it too.
        }
        freePlan()
        free()
    }

    private fun freePlan() {
        lastPlan?.let { free(it) }
        lastPlan = null
    }

    /** Stops [plan]'s search, which ends a blocked wait, and frees it. */
    private fun free(plan: RoutePlan) {
        try {
            plan.cancel()
        } catch (_: InternalException) {
            // As in [call]. Freeing the plan stops it too.
        }
        plan.close()
    }

    /** A control of the simulated drive: nothing happens when the trip is not one. */
    private inline fun simulated(block: () -> Unit) = call(Unit) {
        try {
            block()
        } catch (_: NavException) {
            // No simulated trip (any more).
        }
    }

    /**
     * [block], or [otherwise] once the navigator is closed or when Rust panics ([onPanic] first).
     * The panic is dropped without a trace: uncaught, its message would reach the system log.
     */
    private inline fun <T> call(otherwise: T, onPanic: () -> Unit = {}, block: () -> T): T {
        if (closed) return otherwise
        return try {
            block()
        } catch (e: CancellationException) {
            // An IllegalStateException too, but not ours.
            throw e
        } catch (_: IllegalStateException) {
            otherwise
        } catch (_: InternalException) {
            onPanic()
            otherwise
        }
    }
}
