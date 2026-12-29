// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.search.SearchState
import org.brumie.ffi.SearchHit

/** What is over the map. In memory only: a place is never saved with the activity. */
internal sealed interface Screen {
    data object Browsing : Screen

    class Searching(val search: SearchState) : Screen

    /** The place sheet of [hit], found by [search]. */
    class Place(val search: SearchState, val hit: SearchHit) : Screen

    data object Driving : Screen

    /**
     * Where the system's back leads; null: out of the app. A trip only ends with its End
     * button, never with a stray swipe from the edge.
     */
    fun back(): Screen? = when (this) {
        Browsing -> null
        is Searching -> Browsing
        is Place -> Searching(search)
        Driving -> Driving
    }
}
