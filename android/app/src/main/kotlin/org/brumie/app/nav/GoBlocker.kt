// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import androidx.annotation.StringRes
import org.brumie.app.R

/** What a real trip still waits for once the permission is granted; null: nothing. */
@StringRes
fun goBlocker(locationOn: Boolean, hasPosition: Boolean): Int? = when {
    // First: a fix from just before does not help, no other will come.
    !locationOn -> R.string.gps_off
    hasPosition -> null
    else -> R.string.drive_waiting
}
