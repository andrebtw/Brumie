// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import kotlin.math.abs
import kotlin.math.min
import kotlin.math.sign

/**
 * Decides what a two-finger gesture is, once, and gates rotation. One instance per gesture
 * (make a new one when the number of fingers changes).
 *
 * All displacements are totals since the gesture started, in px.
 */
internal class TwoFingerGesture(private val touchSlopPx: Float) {
    enum class Mode { Undecided, Tilt, PinchRotate }

    var mode = Mode.Undecided
        private set

    private var rotationTotal = 0f
    private var rotationOn = false

    /**
     * @param dy1 vertical move of finger 1 (down is positive), likewise [dy2], [dx1], [dx2].
     * @param fingerAngleDeg angle of the line between the fingers, 0 = horizontal.
     * @param spanRatio current distance between the fingers over the starting distance.
     * @param rotationDeg total finger rotation so far.
     *
     * Tilt: both fingers moved past the touch slop vertically in the same direction, each
     * mostly vertical (at least twice its horizontal move), fingers side by side (line within
     * 30 degrees of horizontal) and the span about constant. Anything else that moves past the
     * slop is a pinch/rotate. The first decision holds.
     */
    fun classify(
        dy1: Float,
        dy2: Float,
        dx1: Float,
        dx2: Float,
        fingerAngleDeg: Float,
        spanRatio: Float,
        rotationDeg: Float,
    ): Mode {
        if (mode != Mode.Undecided) return mode
        val bothVertical = abs(dy1) > touchSlopPx && abs(dy2) > touchSlopPx &&
            sign(dy1) == sign(dy2) &&
            abs(dy1) >= 2f * abs(dx1) && abs(dy2) >= 2f * abs(dx2)
        val a = abs(fingerAngleDeg) % 180f
        val sideBySide = min(a, 180f - a) <= TILT_MAX_LINE_ANGLE_DEG
        val spanSteady = abs(spanRatio - 1f) < TILT_MAX_SPAN_CHANGE
        if (bothVertical && sideBySide && spanSteady) {
            mode = Mode.Tilt
            return mode
        }
        val moved = maxOf(abs(dx1), abs(dy1), abs(dx2), abs(dy2)) > touchSlopPx ||
            !spanSteady || abs(rotationDeg) > ROTATION_START_DEG
        if (!moved) return mode
        // Parallel vertical moves where only one finger has left the slop yet: wait for the
        // other, or a tilt would be taken for a pinch.
        val onlyOnePassed = sideBySide && spanSteady && sign(dy1) == sign(dy2) &&
            abs(dy1) >= 2f * abs(dx1) && abs(dy2) >= 2f * abs(dx2) &&
            (abs(dy1) <= touchSlopPx || abs(dy2) <= touchSlopPx) &&
            abs(rotationDeg) <= ROTATION_START_DEG
        if (onlyOnePassed) return mode
        mode = Mode.PinchRotate
        return mode
    }

    /**
     * Rotation to apply for one more [deltaDeg] of finger rotation (positive = clockwise).
     * Nothing until the total passes 8 degrees; then the whole total at once, and every
     * later delta as it comes.
     */
    fun rotationToApply(deltaDeg: Float): Float {
        if (rotationOn) return deltaDeg
        rotationTotal += deltaDeg
        if (abs(rotationTotal) <= ROTATION_START_DEG) return 0f
        rotationOn = true
        return rotationTotal
    }

    companion object {
        const val ROTATION_START_DEG = 8f
        const val TILT_DEG_PER_DP = 0.3f
        const val TILT_MAX_LINE_ANGLE_DEG = 30f
        const val TILT_MAX_SPAN_CHANGE = 0.1f

        /** Pitch change for a centroid move of [centroidDyPx] (down positive); up tilts more. */
        fun tiltDegrees(centroidDyPx: Float, density: Float): Float =
            -centroidDyPx / density * TILT_DEG_PER_DP
    }
}
