// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import org.brumie.app.map.TwoFingerGesture.Mode
import org.junit.Assert.assertEquals
import org.junit.Test

class TwoFingerGestureTest {
    private val slop = 8f
    private fun gesture() = TwoFingerGesture(slop)

    @Test
    fun parallelVerticalMoveIsTilt() {
        val g = gesture()
        // Both fingers up 20 px, 2 px sideways, fingers side by side, same span.
        val mode = g.classify(-20f, -22f, 2f, -1f, 3f, 1.02f, 1f)
        assertEquals(Mode.Tilt, mode)
        // Both down works too.
        assertEquals(Mode.Tilt, gesture().classify(25f, 25f, 0f, 3f, -5f, 1f, 0f))
    }

    @Test
    fun pinchIsNotTilt() {
        // Fingers move apart horizontally and a little up.
        assertEquals(Mode.PinchRotate, gesture().classify(-10f, -10f, -30f, 30f, 0f, 1.4f, 0f))
        // Opposite vertical directions (a twist) is not tilt either.
        assertEquals(Mode.PinchRotate, gesture().classify(-20f, 20f, 0f, 0f, 0f, 1f, 15f))
    }

    @Test
    fun fingersOneAboveTheOtherAreNotTilt() {
        // Both move up in parallel, but the line between them is vertical.
        assertEquals(Mode.PinchRotate, gesture().classify(-20f, -20f, 0f, 0f, 90f, 1f, 0f))
        // 35 degrees is over the limit; 30 is not.
        assertEquals(Mode.PinchRotate, gesture().classify(-20f, -20f, 0f, 0f, 35f, 1f, 0f))
        assertEquals(Mode.Tilt, gesture().classify(-20f, -20f, 0f, 0f, 30f, 1f, 0f))
        assertEquals(Mode.Tilt, gesture().classify(-20f, -20f, 0f, 0f, 175f, 1f, 0f))
    }

    @Test
    fun undecidedUntilAMovePassesTheSlop() {
        val g = gesture()
        assertEquals(Mode.Undecided, g.classify(-3f, -2f, 1f, 0f, 0f, 1.01f, 0f))
        assertEquals(Mode.Tilt, g.classify(-12f, -12f, 1f, 0f, 0f, 1.01f, 0f))
    }

    @Test
    fun smallRotationIsIgnoredUntil8Degrees() {
        val g = gesture()
        assertEquals(0f, g.rotationToApply(3f), 0f)
        assertEquals(0f, g.rotationToApply(4f), 0f) // total 7
        // Total 9 passes 8: all 9 degrees apply at once, no jump left behind.
        assertEquals(9f, g.rotationToApply(2f), 1e-4f)
        assertEquals(1.5f, g.rotationToApply(1.5f), 1e-4f)
        // Counterclockwise works the same way.
        val h = gesture()
        assertEquals(0f, h.rotationToApply(-7f), 0f)
        assertEquals(-10f, h.rotationToApply(-3f), 1e-4f)
    }

    @Test
    fun decisionHolds() {
        val g = gesture()
        assertEquals(Mode.Tilt, g.classify(-20f, -20f, 0f, 0f, 0f, 1f, 0f))
        // A later pinch-like reading does not change it.
        assertEquals(Mode.Tilt, g.classify(-20f, 20f, 40f, -40f, 80f, 1.8f, 30f))
        val p = gesture()
        assertEquals(Mode.PinchRotate, p.classify(0f, 0f, -30f, 30f, 0f, 1.5f, 0f))
        assertEquals(Mode.PinchRotate, p.classify(-30f, -30f, 0f, 0f, 0f, 1f, 0f))
    }

    @Test
    fun tiltDegreesPerDp() {
        // 0.3 degrees per dp, up (negative y) tilts more; density 2 px per dp.
        assertEquals(3f, TwoFingerGesture.tiltDegrees(-20f, 2f), 1e-4f)
        assertEquals(-3f, TwoFingerGesture.tiltDegrees(20f, 2f), 1e-4f)
    }

    @Test
    fun oneFingerPastTheSlopWaitsForTheOther() {
        val g = gesture()
        assertEquals(Mode.Undecided, g.classify(-20f, -3f, 0f, 0f, 0f, 1f, 0f))
        assertEquals(Mode.Tilt, g.classify(-20f, -12f, 0f, 0f, 0f, 1f, 0f))
    }

    @Test
    fun pinchRotateCatchesUpWhatMovedWhileUndecided() {
        val g = gesture()
        // 6 degrees of twist while undecided: nothing applied yet.
        assertEquals(Mode.Undecided, g.classify(1f, -1f, 0f, 0f, 0f, 1f, 6f))
        // The span change decides; the catch-up carries the whole move and the 6 degrees
        // only count toward the gate.
        assertEquals(Mode.PinchRotate, g.classify(1f, -1f, -9f, 9f, 0f, 1.2f, 6f))
        val c = g.catchUp(3f, -2f, 1.2f, 6f)
        assertEquals(3f, c.panX, 0f)
        assertEquals(-2f, c.panY, 0f)
        assertEquals(1.2f, c.zoom, 0f)
        assertEquals(0f, c.rotationDeg, 0f)
        // +3 more passes 8: the whole 9 degrees apply, no jump left behind.
        assertEquals(9f, g.rotationToApply(3f), 1e-4f)
    }

    @Test
    fun pureTwistCatchesUpAllOfIt() {
        val g = gesture()
        assertEquals(Mode.PinchRotate, g.classify(0f, 0f, 0f, 0f, 0f, 1f, 9f))
        assertEquals(9f, g.catchUp(0f, 0f, 1f, 9f).rotationDeg, 1e-4f)
        assertEquals(1f, g.rotationToApply(1f), 1e-4f)
    }

    @Test
    fun tiltCatchesUpTheCentroidMove() {
        val g = gesture()
        assertEquals(Mode.Tilt, g.classify(-12f, -10f, 0f, 0f, 0f, 1f, 0f))
        val c = g.catchUp(0f, -11f, 1f, 0f)
        assertEquals(-11f, c.tiltDy, 0f)
        assertEquals(3.3f, TwoFingerGesture.tiltDegrees(c.tiltDy, 1f), 1e-3f)
    }
}
