// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

/** What a recenter that found no fresh position does next. */
internal enum class RecenterStep { WAIT, RECENTER, GIVE_UP }

/**
 * A recenter waiting for a fresh position: at most [maxLooks] looks at it. [touches] is how often
 * the map had been touched when it was asked for (`MapTaps.touches`). Where the camera is says
 * nothing: the app itself has moved it to the last known position meanwhile.
 */
internal class RecenterWait(private val touches: Int, private val maxLooks: Int) {
    private var looks = 0

    fun look(hasPosition: Boolean, touches: Int): RecenterStep {
        looks++
        return when {
            hasPosition -> if (touches == this.touches) RecenterStep.RECENTER else RecenterStep.GIVE_UP
            looks >= maxLooks -> RecenterStep.GIVE_UP
            else -> RecenterStep.WAIT
        }
    }
}
