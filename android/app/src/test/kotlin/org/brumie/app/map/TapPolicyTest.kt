// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.ui.geometry.Offset
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TapPolicyTest {
    private var picks = true
    private val policy = TapPolicy(
        touchSlopPx = 8f, doubleTapSlopPx = 100f, doubleTapMs = 300, longPressMs = 400,
    ) { picks }
    private val at = Offset(50f, 60f)
    private val near = Offset(55f, 60f)

    /** A tap from [ms] to 50 ms later. */
    private fun tap(ms: Long, at: Offset = this.at): MapTap? {
        assertNull(policy.down(ms, at))
        return policy.up(ms + 50, at)
    }

    @Test fun singleTapWaitsForTheDoubleTapTime() {
        assertNull(tap(1000))
        assertEquals(1350L, policy.deadline())
        assertNull(policy.time(1349))
        assertEquals(MapTap.Tap(at), policy.time(1350))
        assertNull("only once", policy.time(1400))
        assertNull(policy.deadline())

        assertNull(tap(2000))
        assertEquals(MapTap.DoubleTap(near), tap(2200, near))
        assertNull("the first tap is part of it", policy.time(9000))
        assertNull(policy.deadline())
    }

    @Test fun aLateSecondTapIsAnotherTap() {
        assertNull(tap(1000))
        // Its down comes before the timer has run.
        assertEquals(MapTap.Tap(at), policy.down(1360, near))
        assertNull(policy.up(1400, near))
        assertEquals(MapTap.Tap(near), policy.time(1700))
    }

    @Test fun aSecondTapFarAwayStartsAnew() {
        assertNull(tap(1000))
        val far = Offset(500f, 60f)
        assertNull(tap(1100, far))
        assertEquals(MapTap.Tap(far), policy.time(1450))
    }

    @Test fun aDragOrAPinchAfterATapDropsIt() {
        assertNull(tap(1000))
        assertNull(policy.down(1100, at))
        policy.moved(Offset(90f, 60f))
        assertNull(policy.up(1200, at))
        assertNull(policy.time(9000))
    }

    @Test fun longPressNeedsAStillFinger() {
        assertNull(policy.down(1000, at))
        policy.moved(near)
        assertEquals(1400L, policy.deadline())
        assertNull(policy.time(1399))
        assertEquals(MapTap.LongPress(at), policy.time(1400))
        assertNull("fires once", policy.time(1500))
        assertNull(policy.deadline())
        assertNull("and is no tap", policy.up(1600, at))
        assertNull(policy.time(9000))

        assertNull(policy.down(10_000, at))
        policy.moved(Offset(59f, 60f))
        policy.moved(at)
        assertNull("moved, even if it came back", policy.time(10_400))
        assertNull(policy.up(10_450, at))

        assertNull(policy.down(20_000, at))
        policy.noTap()
        assertNull(policy.deadline())
        assertNull(policy.time(20_400))
        assertNull(policy.up(20_450, at))
        assertNull(policy.time(29_000))
    }

    @Test fun aTouchThatStopsAFlingOnlyStopsIt() {
        assertNull(policy.down(1000, at, stopsFling = true))
        assertNull("no long press to wait for", policy.deadline())
        assertNull(policy.time(1400))
        assertNull(policy.up(1450, at))
        assertNull("no tap", policy.time(9000))

        assertNull(policy.down(10_000, at, stopsFling = true))
        assertNull(policy.up(10_050, at))
        assertNull("nor half of a double tap", tap(10_100))
        assertEquals(MapTap.Tap(at), policy.time(10_450))
    }

    @Test fun aHoldSeenOnlyAtItsEndIsALongPress() {
        assertNull(policy.down(1000, at))
        assertEquals(MapTap.LongPress(at), policy.up(1500, at))
        assertNull(policy.time(9000))
    }

    @Test fun drivingIgnoresTapsAndLongPresses() {
        picks = false
        assertNull(policy.down(1000, at))
        assertNull(policy.deadline())
        assertNull(policy.time(1400))
        assertNull(policy.up(1500, at))

        assertNull(tap(2000))
        assertNull(policy.deadline())
        assertNull(policy.time(2350))
        assertNull(tap(3000))
        assertEquals("still zooms", MapTap.DoubleTap(at), tap(3100))

        // A trip starts while a tap waits.
        picks = true
        assertNull(tap(4000))
        picks = false
        assertNull(policy.time(4350))
        picks = true
        assertNull("not kept for later", policy.time(9000))
    }

    /** The caller sets no timer while nothing can be picked: only the next touch comes. */
    @Test fun aTapWhileDrivingIsNoTapOnceTheTripEnded() {
        picks = false
        assertNull(tap(1000))
        assertNull(policy.deadline())
        picks = true
        assertNull("nor is there a timer for it now", policy.deadline())
        assertNull(policy.down(60_000, at))
        assertNull(policy.up(60_050, at))
        assertEquals("the new tap is one", MapTap.Tap(at), policy.time(60_350))
    }

    @Test fun aTapJustBeforeATripIsDropped() {
        assertNull(tap(1000))
        picks = false
        assertEquals("its timer still runs", 1350L, policy.deadline())
        assertNull(policy.time(1350))
        picks = true
        assertNull("gone for good", policy.down(60_000, at))
    }

    @Test fun aTouchDuringTheTripDropsTheTapBeforeIt() {
        assertNull(tap(1000))
        picks = false
        assertNull(policy.down(5000, at))
        assertNull(policy.up(5050, at))
        picks = true
        assertNull(policy.down(60_000, at))
    }
}
