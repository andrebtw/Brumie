// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import androidx.annotation.StringRes
import org.brumie.app.R
import org.brumie.ffi.NavException

/** The localized reason a trip did not start. */
@StringRes
fun NavException.messageRes(): Int = when (this) {
    is NavException.NoRouting -> R.string.nav_err_no_routing
    is NavException.NoPosition -> R.string.drive_waiting
    is NavException.NoRoadNearOrigin -> R.string.nav_err_origin
    is NavException.NoRoadNearDestination -> R.string.nav_err_destination
    is NavException.NoRoute -> R.string.nav_err_no_route
    is NavException.Superseded -> R.string.nav_err_superseded
    is NavException.Closed -> R.string.nav_err_closed
    is NavException.NotAvailable -> R.string.nav_err_not_available
}
