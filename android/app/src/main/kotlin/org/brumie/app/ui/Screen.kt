// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.route.Field
import org.brumie.app.route.RoutePlanner
import org.brumie.app.search.SearchState
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.SearchHit

/** What a picked search result is for. */
internal sealed interface SearchTarget {
    /** Its place sheet. */
    data object PlaceSheet : SearchTarget

    /** An end of the trip prepared in [routes]. */
    class TripEnd(val routes: Screen.Routes, val field: Field) : SearchTarget
}

/** What is over the map. In memory only: a place is never saved with the activity. */
internal sealed interface Screen {
    data object Browsing : Screen

    class Searching(val search: SearchState, val target: SearchTarget) : Screen

    /** The place sheet of [hit], opened from [back]. */
    class Place(val hit: SearchHit, val back: Screen) : Screen

    /**
     * The places [hits] of category [id] as pins, nearest first, opened from [back]. [center] is
     * the reference of their distances when there is no position.
     */
    class Category(
        val id: UShort,
        val hits: List<SearchHit>,
        val back: Screen,
        val center: GeoPoint,
    ) : Screen

    /** The route selector, opened from [back]. */
    class Routes(val planner: RoutePlanner, val back: Screen) : Screen

    /** A long press on the map picks [field] of the trip prepared in [selector]. */
    class PickPoint(val selector: Routes, val field: Field) : Screen

    data object Driving : Screen

    /**
     * Where the system's back leads; null: out of the app. A trip only ends with its End
     * button, never with a stray swipe from the edge.
     */
    fun back(): Screen? = when (this) {
        Browsing -> null
        is Searching -> routes ?: Browsing
        is Place -> back
        is Category -> back
        is Routes -> back
        is PickPoint -> selector
        Driving -> Driving
    }

    /** The category whose pins are on the map. */
    val pinned: Category?
        get() = this as? Category ?: (this as? Place)?.back as? Category

    /** The route selector this screen is, or belongs to. */
    val routes: Routes?
        get() = when (this) {
            is Routes -> this
            is PickPoint -> selector
            is Searching -> (target as? SearchTarget.TripEnd)?.routes
            Browsing, is Place, is Category, Driving -> null
        }

    /** Taps and long presses on the map pick places; in the route selector, long presses only. */
    val takesTaps: Boolean
        get() = when (this) {
            Browsing, is Place, is Category, is Routes, is PickPoint -> true
            is Searching, Driving -> false
        }

    /** The map without a place sheet: where a tap beside the place leads. */
    fun map(): Screen = pinned ?: Browsing

    /** The sheet of [hit], picked on the map: it closes to the map, not to a sheet before. */
    fun place(hit: SearchHit): Place = Place(hit, map())
}
