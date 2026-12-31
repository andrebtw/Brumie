// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.ui.geometry.Offset

/** What a still finger did, at a point in map px. */
internal sealed interface MapTap {
    data class Tap(val at: Offset) : MapTap

    data class DoubleTap(val at: Offset) : MapTap

    data class LongPress(val at: Offset) : MapTap
}

/**
 * Tells taps, double taps and long presses apart. The caller hands it every first finger down
 * ([down]), its moves ([moved]), its release ([up]), and calls [time] once [deadline] has come.
 * Times are uptime milliseconds, points are px.
 *
 * A single tap is one only when the time for a second tap is over. While [picks] is false
 * (nothing to pick on the map: a trip runs) only double taps come out.
 */
internal class TapPolicy(
    private val touchSlopPx: Float,
    private val doubleTapSlopPx: Float,
    private val doubleTapMs: Long,
    private val longPressMs: Long,
    private val picks: () -> Boolean,
) {
    private class Press(
        val atMs: Long,
        val at: Offset,
        val second: Boolean,
        /** Neither moved past the slop, nor ruled out by [noTap], nor a long press yet. */
        var still: Boolean,
    )

    /** [picked]: places could be picked then. If not, it can only become a double tap. */
    private class Released(val atMs: Long, val at: Offset, val picked: Boolean)

    /** The finger on the map. */
    private var press: Press? = null

    /** The last single tap, while a second one can still follow. */
    private var waiting: Released? = null

    /** When [time] has something to do; null: not before the next touch. */
    fun deadline(): Long? {
        // Also when a trip has started since: the tap must go in time, not wait for its end.
        val press = press ?: return waiting?.takeIf { it.picked }?.let { it.atMs + doubleTapMs }
        return if (press.still && picks()) press.atMs + longPressMs else null
    }

    /**
     * The first finger goes down. Gives a tap whose time was over but not asked for yet. One that
     * [stopsFling] does only that: it is no tap, no half of a double tap and no long press.
     */
    fun down(ms: Long, at: Offset, stopsFling: Boolean = false): MapTap? {
        val overdue = time(ms)
        val second = waiting?.let { (at - it.at).getDistance() <= doubleTapSlopPx } == true
        waiting = null
        press = Press(ms, at, second, still = !stopsFling)
        return overdue
    }

    /** The only finger is at [at]. */
    fun moved(at: Offset) {
        press?.let { if ((at - it.at).getDistance() > touchSlopPx) it.still = false }
    }

    /** A second finger came, or the system took the touch over. */
    fun noTap() {
        press?.still = false
    }

    /** The last finger goes up. */
    fun up(ms: Long, at: Offset): MapTap? {
        moved(at)
        val overdue = time(ms)
        val ended = press
        press = null
        if (ended == null || !ended.still || ms - ended.atMs >= longPressMs) return overdue
        if (ended.second) return MapTap.DoubleTap(at)
        waiting = Released(ms, ended.at, picks())
        return null
    }

    /** It is [ms] now. */
    fun time(ms: Long): MapTap? {
        val press = press
        if (press != null) {
            if (!press.still || ms - press.atMs < longPressMs || !picks()) return null
            press.still = false
            return MapTap.LongPress(press.at)
        }
        val tap = waiting?.takeIf { ms - it.atMs >= doubleTapMs } ?: return null
        waiting = null
        return if (tap.picked && picks()) MapTap.Tap(tap.at) else null
    }
}
