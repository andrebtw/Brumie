// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import org.brumie.ffi.GeoPoint
import org.brumie.ffi.PlanState
import org.brumie.ffi.RoutePlan
import org.brumie.ffi.TripOptions

/** What the route selector needs of a [NavSession], which says what each does. Main thread. */
interface RouteSource {
    fun options(): TripOptions

    fun setOptions(o: TripOptions)

    suspend fun plan(from: GeoPoint?, to: GeoPoint, onState: (PlanState, RoutePlan) -> Unit): Int?
}
