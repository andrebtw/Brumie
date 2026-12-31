// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.brumie.app.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RecenterWaitTest {
    private val wait = RecenterWait(touches = 7, maxLooks = 4)

    /** The camera went to the old position first; nobody touched the map. */
    @Test fun aFreshFixAfterAnOldPositionRecentersAgain() {
        assertEquals(RecenterStep.WAIT, wait.look(locationOn = true, hasPosition = false, touches = 7))
        assertEquals(RecenterStep.RECENTER, wait.look(locationOn = true, hasPosition = true, touches = 7))
    }

    @Test fun aGestureInBetweenLeavesTheMapToTheUser() {
        assertEquals(RecenterStep.WAIT, wait.look(locationOn = true, hasPosition = false, touches = 7))
        // Still waiting: the message about the missing position goes once there is one.
        assertEquals(RecenterStep.WAIT, wait.look(locationOn = true, hasPosition = false, touches = 8))
        assertEquals(RecenterStep.GIVE_UP, wait.look(locationOn = true, hasPosition = true, touches = 8))
    }

    @Test fun givesUpInTheEnd() {
        repeat(3) { assertEquals(RecenterStep.WAIT, wait.look(locationOn = true, hasPosition = false, touches = 7)) }
        assertEquals(RecenterStep.GIVE_UP, wait.look(locationOn = true, hasPosition = false, touches = 7))
    }

    /** Switching it on takes a while, and no position can come before. */
    @Test fun timeWithoutLocationDoesNotCount() {
        repeat(9) { assertEquals(RecenterStep.WAIT, wait.look(locationOn = false, hasPosition = false, touches = 7)) }
        repeat(3) { assertEquals(RecenterStep.WAIT, wait.look(locationOn = true, hasPosition = false, touches = 7)) }
        assertEquals(RecenterStep.GIVE_UP, wait.look(locationOn = true, hasPosition = false, touches = 7))
    }

    @Test fun saysWhatIsMissing() {
        assertEquals(R.string.position_off, positionMissing(locationOn = false, hasPosition = false))
        assertEquals("on, no fix yet", R.string.drive_waiting, positionMissing(locationOn = true, hasPosition = false))
        assertNull(positionMissing(locationOn = true, hasPosition = true))
    }
}
