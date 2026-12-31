// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.annotation.StringRes
import org.brumie.app.R

/** What a recenter that found no fresh position does next. */
internal enum class RecenterStep { WAIT, RECENTER, GIVE_UP }

/**
 * A recenter waiting for a fresh position: at most [maxLooks] looks at it with location switched
 * on. [touches] is how often the map had been touched when it was asked for (`MapTaps.touches`).
 * Where the camera is says nothing: the app itself has moved it to the last known position
 * meanwhile.
 */
internal class RecenterWait(private val touches: Int, private val maxLooks: Int) {
    private var looks = 0

    fun look(locationOn: Boolean, hasPosition: Boolean, touches: Int): RecenterStep {
        if (locationOn) looks++
        return when {
            hasPosition -> if (touches == this.touches) RecenterStep.RECENTER else RecenterStep.GIVE_UP
            looks >= maxLooks -> RecenterStep.GIVE_UP
            else -> RecenterStep.WAIT
        }
    }
}

/** What a recenter waits for; null: nothing. */
@StringRes
internal fun positionMissing(locationOn: Boolean, hasPosition: Boolean): Int? = when {
    hasPosition -> null
    locationOn -> R.string.drive_waiting
    else -> R.string.position_off
}
