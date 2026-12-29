// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FastRatePolicyTest {
    private val policy = FastRatePolicy()

    private fun frame(more: Boolean): RateChange {
        policy.frameStarted()
        return policy.frameDone(more)
    }

    /** The driving screen looks for a new fix 4 times a second. */
    @Test fun polledFramesOfAStillMapAskForNothing() {
        repeat(20) { assertEquals(RateChange.KEEP, frame(more = false)) }
        assertTrue(policy.mayIdle())
    }

    /** The first frame draws the fix, the second finds nothing to move. */
    @Test fun aFixOfAStillCarAsksForNothing() {
        repeat(5) {
            assertEquals(RateChange.KEEP, frame(more = true))
            assertEquals(RateChange.KEEP, frame(more = false))
            assertEquals(RateChange.KEEP, frame(more = false))
        }
    }

    @Test fun motionFoundByAPollRaisesAtItsSecondFrame() {
        assertEquals(RateChange.KEEP, frame(more = true))
        assertEquals(RateChange.RAISE, frame(more = true))
        assertEquals(RateChange.RAISE, frame(more = true))
        assertFalse(policy.mayIdle())
        assertEquals(RateChange.HOLD, frame(more = false))
        assertTrue(policy.mayIdle())
    }

    /** Polls during the hold neither restart it nor stop it. */
    @Test fun pollsDoNotProlongTheHold() {
        policy.wake()
        assertEquals(RateChange.HOLD, frame(more = false))
        assertEquals(RateChange.KEEP, frame(more = false))
        assertEquals(RateChange.KEEP, frame(more = true))
        assertTrue(policy.mayIdle())
    }

    @Test fun aTouchedFrameHoldsHoweverShort() {
        policy.wake()
        assertFalse(policy.mayIdle())
        assertEquals(RateChange.RAISE, frame(more = true))
        assertEquals(RateChange.HOLD, frame(more = false))
        // The next touch comes during the hold.
        policy.wake()
        assertFalse(policy.mayIdle())
        assertEquals(RateChange.HOLD, frame(more = false))
        assertTrue(policy.mayIdle())
    }
}
