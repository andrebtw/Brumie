// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class RecenterWaitTest {
    private val wait = RecenterWait(touches = 7, maxLooks = 4)

    /** The camera went to the old position first; nobody touched the map. */
    @Test fun aFreshFixAfterAnOldPositionRecentersAgain() {
        assertEquals(RecenterStep.WAIT, wait.look(hasPosition = false, touches = 7))
        assertEquals(RecenterStep.RECENTER, wait.look(hasPosition = true, touches = 7))
    }

    @Test fun aGestureInBetweenLeavesTheMapToTheUser() {
        assertEquals(RecenterStep.WAIT, wait.look(hasPosition = false, touches = 7))
        // Still waiting: the message about the missing position goes once there is one.
        assertEquals(RecenterStep.WAIT, wait.look(hasPosition = false, touches = 8))
        assertEquals(RecenterStep.GIVE_UP, wait.look(hasPosition = true, touches = 8))
    }

    @Test fun givesUpInTheEnd() {
        repeat(3) { assertEquals(RecenterStep.WAIT, wait.look(hasPosition = false, touches = 7)) }
        assertEquals(RecenterStep.GIVE_UP, wait.look(hasPosition = false, touches = 7))
    }
}
