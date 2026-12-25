// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.unit.Velocity
import org.brumie.ffi.MapView

/**
 * Pan, fling, pinch and double-tap zoom on [map]. Put it on a box that covers the map surface
 * exactly, so pointer positions (Compose px) are surface px, the space the map's camera uses.
 *
 * One gesture runs from the first finger down to the last finger up:
 * - First down: stops a fling or zoom animation.
 * - One finger: nothing until it moves past the touch slop, then it drags the map (the whole
 *   move, so the map stays under the finger).
 * - Two or more fingers: pan by the centroid's move and zoom about the centroid. A finger
 *   left after a pinch keeps dragging, with no slop.
 * - Last up after a one-finger drag: fling with the finger's velocity (px/s). The map ignores
 *   a slow release.
 * - A tap (no drag, no second finger, shorter than a long press) followed by a second tap that
 *   goes down within the double-tap timeout and near the first: zoom in one level about the
 *   second tap, on its release.
 *
 * Every call only queues input in the map (it never waits for the render thread) and is
 * followed by [RenderThread.requestFrame]. Positions are never logged.
 *
 * @param doubleTapSlopPx how far apart two taps may be and still make a double tap
 *   (the platform's `ViewConfiguration.scaledDoubleTapSlop`).
 */
internal fun Modifier.mapGestures(
    map: MapView,
    frames: RenderThread,
    doubleTapSlopPx: Float,
): Modifier = pointerInput(map, frames, doubleTapSlopPx) {
    // The last single tap, while it can still become a double tap.
    var tapUpTime = 0L
    var tapPosition = Offset.Zero
    var tapValid = false
    val maxFling = viewConfiguration.maximumFlingVelocity

    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        map.stopMotion()
        frames.requestFrame()

        val secondTap = tapValid &&
            down.uptimeMillis - tapUpTime <= viewConfiguration.doubleTapTimeoutMillis &&
            (down.position - tapPosition).getDistance() <= doubleTapSlopPx
        tapValid = false

        val velocity = VelocityTracker()
        velocity.addPosition(down.uptimeMillis, down.position)
        var slop = Offset.Zero
        var dragging = false
        var multiTouch = false
        // A one-finger drag since the last change of finger count: only that can fling.
        var singleDrag = false
        var lastPosition = down.position
        var lastTime = down.uptimeMillis

        while (true) {
            val event = awaitPointerEvent()
            val pressed = event.changes.count { it.pressed }
            if (pressed == 0) {
                val up = event.changes.firstOrNull()
                if (up != null) {
                    lastPosition = up.position
                    lastTime = up.uptimeMillis
                    // The release can carry a last move.
                    val delta = up.positionChange()
                    if (dragging && delta != Offset.Zero) {
                        map.pan(delta.x, delta.y)
                        frames.requestFrame()
                        up.consume()
                    }
                }
                break
            }
            if (pressed >= 2) {
                multiTouch = true
                dragging = true
                singleDrag = false
                velocity.resetTracking()
                val zoom = event.calculateZoom()
                val pan = event.calculatePan()
                val centroid = event.calculateCentroid(useCurrent = true)
                // Pan first, then zoom about the current centroid: the content that was under
                // the previous centroid ends up under the current one, scaled about it.
                if (pan != Offset.Zero) map.pan(pan.x, pan.y)
                if (zoom != 1f && centroid != Offset.Unspecified) map.zoomBy(zoom, centroid.x, centroid.y)
                if (zoom != 1f || pan != Offset.Zero) frames.requestFrame()
                event.changes.forEach { if (it.positionChange() != Offset.Zero) it.consume() }
                continue
            }
            val change = event.changes.first { it.pressed }
            val delta = change.positionChange()
            velocity.addPosition(change.uptimeMillis, change.position)
            if (delta == Offset.Zero) continue
            if (!dragging) {
                slop += delta
                if (slop.getDistance() <= viewConfiguration.touchSlop) continue
                dragging = true
                map.pan(slop.x, slop.y)
            } else {
                map.pan(delta.x, delta.y)
            }
            singleDrag = true
            frames.requestFrame()
            change.consume()
        }

        if (singleDrag) {
            velocity.addPosition(lastTime, lastPosition)
            val v = velocity.calculateVelocity(Velocity(maxFling, maxFling))
            map.fling(v.x, v.y)
            frames.requestFrame()
        } else if (!dragging && !multiTouch &&
            lastTime - down.uptimeMillis < viewConfiguration.longPressTimeoutMillis
        ) {
            if (secondTap) {
                map.animateZoomBy(2f, lastPosition.x, lastPosition.y)
                frames.requestFrame()
            } else {
                tapValid = true
                tapUpTime = lastTime
                tapPosition = down.position
            }
        }
    }
}
