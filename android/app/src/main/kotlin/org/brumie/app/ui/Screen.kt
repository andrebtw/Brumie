// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.search.SearchState
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.SearchHit

/** What a picked search result is for. */
internal sealed interface SearchTarget {
    /** Its place sheet. */
    data object PlaceSheet : SearchTarget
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

    data object Driving : Screen

    /**
     * Where the system's back leads; null: out of the app. A trip only ends with its End
     * button, never with a stray swipe from the edge.
     */
    fun back(): Screen? = when (this) {
        Browsing -> null
        is Searching -> Browsing
        is Place -> back
        is Category -> back
        Driving -> Driving
    }

    /** The category whose pins are on the map. */
    val pinned: Category?
        get() = this as? Category ?: (this as? Place)?.back as? Category

    /** Taps and long presses on the map pick places. */
    val takesTaps: Boolean
        get() = when (this) {
            Browsing, is Place, is Category -> true
            is Searching, Driving -> false
        }

    /** The map without a place sheet: where a tap beside the place leads. */
    fun map(): Screen = pinned ?: Browsing

    /** The sheet of [hit], picked on the map: it closes to the map, not to a sheet before. */
    fun place(hit: SearchHit): Place = Place(hit, map())
}
