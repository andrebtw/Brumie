// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import org.brumie.app.R
import org.brumie.app.nav.RouteSource
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.RouteCardInfo
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.SearchHit
import org.brumie.ffi.TripOptions

/** The two ends of a trip. */
internal enum class Field { FROM, TO }

/** What an end of the trip is set to. In memory only, and never printed. */
internal sealed interface RouteEnd {
    data object MyLocation : RouteEnd

    /** Not a data class: that would print the place. */
    class Picked(val hit: SearchHit) : RouteEnd
}

/**
 * The trip being prepared in the route selector: its ends, its options and the routes found.
 * Every change of an end or an option cancels the search for routes and starts another; what the
 * one before still answers is dropped. Main thread.
 *
 * "My location" is where [simulateFrom] says (debug builds), else the [position]. It is the start
 * at first, unless location is not [permitted]; an empty start becomes it once it is.
 *
 * [session] owns the plans: [plan] is only ever one it has not freed.
 */
internal class RoutePlanner(
    private val session: RouteSource,
    private val scope: CoroutineScope,
    private val position: () -> GeoPoint?,
    val simulateFrom: () -> GeoPoint?,
    private val permitted: () -> Boolean,
) {
    var from by mutableStateOf<RouteEnd?>(
        if (permitted() || simulateFrom() != null) RouteEnd.MyLocation else null,
    )
        private set

    var to by mutableStateOf<RouteEnd?>(null)
        private set

    // No `private set` here: on the JVM it would clash with [setOptions].
    private val chosen = mutableStateOf(session.options())

    /** What the routes may use. */
    val options: TripOptions get() = chosen.value

    /** In the order they were found: one never changes its place. */
    var cards by mutableStateOf(emptyList<RouteCardInfo>())
        private set

    /** The first card until the user picks. */
    var selected by mutableIntStateOf(0)
        private set

    /** More cards may come. */
    var computing by mutableStateOf(false)
        private set

    /** Why there are no routes. */
    @get:StringRes
    var message by mutableStateOf<Int?>(null)
        private set

    /** The routes of [cards], for the map and the trip. */
    var plan by mutableStateOf<RoutePlan?>(null)
        private set

    /** The search starts once there is a position: see [look]. */
    var waiting by mutableStateOf(false)
        private set

    /** Here, not in the screen: Back from a field's search leaves a moved map where it is. */
    private val fit = RouteFit()

    /** Location was permitted at the last look. */
    private var allowed = permitted()

    /** [start] runs. */
    private var starting = false

    private var job: Job? = null

    /** Counts the searches: only the latest one still speaks. */
    private var request = 0

    /** Why the trip cannot start; null: it can. */
    @get:StringRes
    val startBlocker: Int?
        get() = when {
            from != RouteEnd.MyLocation -> R.string.route_start_needs_location
            to == null -> R.string.route_choose_to
            cards.isEmpty() -> message ?: R.string.search_planning
            else -> null
        }

    /** What a point picked on the map is for: the empty field, else the destination. */
    val freeField: Field get() = if (from == null && to != null) Field.FROM else Field.TO

    /** The place the map marks: the destination, else the start. */
    val marked: GeoPoint?
        get() = ((to as? RouteEnd.Picked) ?: (from as? RouteEnd.Picked))?.hit?.place

    fun swap() {
        if (starting) return
        val start = from
        from = to
        to = start
        replan()
    }

    fun setEnd(field: Field, end: RouteEnd) {
        if (starting) return
        // From the position to itself is no trip: the other end takes what was here.
        when (field) {
            Field.FROM -> {
                if (end == RouteEnd.MyLocation && to == end) to = from
                from = end
            }
            Field.TO -> {
                if (end == RouteEnd.MyLocation && from == end) from = to
                to = end
            }
        }
        replan()
    }

    /** They stay the session's, for the next trips too. */
    fun setOptions(o: TripOptions) {
        if (starting) return
        chosen.value = o
        session.setOptions(o)
        replan()
    }

    fun select(card: Int) {
        if (!starting) selected = card
    }

    /**
     * A new value: the sheet or the routes have changed so much that the camera should go to the
     * routes again, if [wantsFit]. That is at the first card, once all are there, and when the
     * options take the place of the cards or go. Null without routes.
     */
    fun fitKey(showsOptions: Boolean): Any? = plan?.let { Triple(it, computing, showsOptions) }

    /** The camera should go to the routes now. [touches]: see [RouteFit]. */
    fun wantsFit(touches: Int): Boolean = plan?.let { fit.wants(it, touches) } == true

    /**
     * Has [run] start the trip on the selected card of the plan and answers what it does. Until
     * then nothing about the trip changes: it would start on routes just given up.
     */
    suspend fun start(run: suspend (RoutePlan, card: UInt) -> Int?): Int? {
        val ready = plan ?: return R.string.nav_err_superseded
        starting = true
        return try {
            run(ready, selected.toUInt())
        } finally {
            starting = false
        }
    }

    /**
     * Takes in what has come meanwhile: the location permission, for a start still empty, and the
     * position a search waits for.
     */
    fun look() {
        val granted = !allowed && permitted()
        if (granted) allowed = true
        if (granted && from == null && to != RouteEnd.MyLocation) {
            setEnd(Field.FROM, RouteEnd.MyLocation)
        } else if (waiting && position() != null) {
            replan()
        }
    }

    /** The selector is left: nothing is searched or shown any more. */
    fun close() = reset()

    private fun reset() {
        request++
        job?.cancel()
        plan = null
        cards = emptyList()
        selected = 0
        computing = false
        waiting = false
        message = null
    }

    private fun replan() {
        reset()
        val start = from ?: return
        val end = to ?: return
        val a = placeOf(start)
        val b = placeOf(end)
        if (a == null || b == null) {
            waiting = true
            message = R.string.drive_waiting
            return
        }
        val mine = request
        computing = true
        job = scope.launch {
            val reason = session.plan(a, b) { state, found ->
                if (mine == request) {
                    plan = found
                    cards = state.cards
                    computing = !state.done
                }
            }
            if (mine != request) return@launch
            computing = false
            // The session has freed the plan.
            if (reason != null) {
                plan = null
                cards = emptyList()
                message = explain(reason)
            }
        }
    }

    private fun placeOf(end: RouteEnd): GeoPoint? = when (end) {
        RouteEnd.MyLocation -> simulateFrom() ?: position()
        is RouteEnd.Picked -> end.hit.place
    }

    @StringRes
    private fun explain(@StringRes reason: Int): Int? = when (reason) {
        // Not an error: something newer took over.
        R.string.nav_err_superseded -> null
        R.string.nav_err_no_route ->
            if (options.tollsAllowed && options.highwaysAllowed) reason else R.string.route_none_with_options
        else -> reason
    }
}
