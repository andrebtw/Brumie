// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import android.os.SystemClock
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.brumie.app.R
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.GpsFix
import org.brumie.ffi.InternalException
import org.brumie.ffi.NavException
import org.brumie.ffi.NavigatorInterface
import org.brumie.ffi.PlannedRoute
import org.brumie.ffi.SearchHit
import org.brumie.ffi.TripSnapshot

/** Most rows a search shows. */
private const val MAX_HITS = 20u

/**
 * An older fix is no position. As the navigator's own limit (`STALE_FIX_S`), whose clock stops
 * while the phone sleeps.
 */
private const val MAX_FIX_AGE_MS = 30_000L

/**
 * The navigator of one open pack, safe to call until and after the pack is closed.
 *
 * Main thread, except [onFix] (the GPS thread). [search] and [go] do their blocking part on
 * [background]. UniFFI keeps a navigator alive while a call runs in it, and refuses a call made
 * after it was freed with an [IllegalStateException]: here that reads as "closed".
 *
 * The latest fix is kept in memory only, as the search reference. Nothing here is logged.
 */
class NavSession(
    private val navigator: NavigatorInterface,
    private val background: CoroutineDispatcher = Dispatchers.Default,
    /** Milliseconds since boot, sleep included. */
    private val clock: () -> Long = SystemClock::elapsedRealtime,
    private val free: () -> Unit,
) {
    @Volatile
    private var closed = false

    @Volatile
    private var lastFix: TimedFix? = null

    private class TimedFix(val fix: GpsFix, val atMs: Long)

    fun onFix(fix: GpsFix) = call(Unit) {
        lastFix = TimedFix(fix, clock())
        navigator.onFix(fix)
    }

    /** A fix recent enough to start from. */
    fun hasPosition(): Boolean = call(false) { !fixIsOld() && navigator.hasPosition() }

    /** There is a fix, but too old to be where the car is. */
    private fun fixIsOld(): Boolean = lastFix?.let { clock() - it.atMs > MAX_FIX_AGE_MS } == true

    /** Places matching [query], near the position if there is one, else near [center]. */
    suspend fun search(query: String, center: GeoPoint): List<SearchHit> {
        if (query.isBlank()) return emptyList()
        return withContext(background) {
            val fix = lastFix?.fix?.takeIf { hasPosition() }
            val near = if (fix != null) GeoPoint(fix.lon, fix.lat) else center
            call(emptyList()) { navigator.search(query, near, MAX_HITS).hits }
        }
    }

    /**
     * Plans the fastest route from [from] (null: the position) to [to] and starts the trip.
     * Null once the trip runs, else the string resource of the reason it does not. Cancelled
     * while planning, it starts nothing.
     */
    suspend fun go(from: GeoPoint?, to: GeoPoint, simulated: Boolean): Int? {
        if (from == null && fixIsOld()) return R.string.drive_waiting
        var planned: PlannedRoute? = null
        return try {
            withContext(background) { planned = navigator.planFastest(from, to) }
            planned?.let { navigator.startTrip(it, simulated) }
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
     * calls it any more, then a waiting [go] is answered, then the handle goes.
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
        free()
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
