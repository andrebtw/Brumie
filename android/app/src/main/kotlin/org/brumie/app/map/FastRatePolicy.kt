// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import java.util.concurrent.atomic.AtomicBoolean

/** What a drawn frame means for the display's fast rate. */
internal enum class RateChange {
    /** The map moves: ask for the fast rate. */
    RAISE,

    /** The map has just stopped: drop the request once the hold is over. */
    HOLD,

    /** Nothing new. */
    KEEP,
}

/**
 * Decides when frames are worth the display's fast rate. [wake] (a touch, a change of the
 * map) is, at once. Any other frame is only a look at the trip: the fast rate comes once a
 * second frame in a row is wanted, so that a car standing still, whose GPS makes one frame a
 * second, does not keep it.
 *
 * [wake] from any thread, the rest on the render thread.
 */
internal class FastRatePolicy {
    private val woken = AtomicBoolean(false)

    // Render thread only.

    /** The fast rate is asked for, and its hold has not started. */
    private var raised = false

    /** The frame before wanted another one. */
    private var running = false

    fun wake() = woken.set(true)

    /** Before each frame. */
    fun frameStarted() {
        if (woken.getAndSet(false)) raised = true
    }

    /** After each frame; [more] when it wants another one. */
    fun frameDone(more: Boolean): RateChange {
        if (more && running) raised = true
        running = more
        return when {
            !raised -> RateChange.KEEP
            more -> RateChange.RAISE
            else -> {
                raised = false
                RateChange.HOLD
            }
        }
    }

    /** At the end of the hold: true unless the map moves again or is about to. */
    fun mayIdle(): Boolean = !raised && !woken.get()
}
