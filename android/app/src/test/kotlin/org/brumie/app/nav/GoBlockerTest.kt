// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import org.brumie.app.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GoBlockerTest {
    @Test fun waitsForAPosition() {
        assertEquals(R.string.drive_waiting, goBlocker(locationOn = true, hasPosition = false))
        assertNull(goBlocker(locationOn = true, hasPosition = true))
    }

    /** Also just after switching it off: the last fix is still fresh, but no other will come. */
    @Test fun saysThatLocationIsOff() {
        assertEquals(R.string.gps_off, goBlocker(locationOn = false, hasPosition = false))
        assertEquals(R.string.gps_off, goBlocker(locationOn = false, hasPosition = true))
    }
}
