// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.os.SystemClock
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateRotation
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.unit.Velocity
import kotlin.math.atan2
import org.brumie.ffi.MapView

/**
 * Who gets the single taps and long presses on the map, set by what is drawn over the map, and
 * whether the user touches it at all. Main thread only.
 */
internal class MapTaps {
    /** How often a first finger went down on the map: the user has taken it over since. */
    var touches = 0
        private set

    fun touched() {
        touches++
    }

    /** Places can be picked right now; else [onTap] is not called. */
    var picks: () -> Boolean = { false }

    /** Never called with a double tap: the map zooms on those itself. */
    var onTap: (MapTap) -> Unit = {}
}

/**
 * Pan, fling, pinch and double-tap zoom on [map], other taps to [taps]. Put it on a box that
 * covers the map surface exactly, so pointer positions (Compose px) are surface px, the space the
 * map's camera uses.
 *
 * One gesture runs from the first finger down to the last finger up:
 * - First down: stops a fling or zoom animation. One that stops a fling is no tap.
 * - One finger: nothing until it moves past the touch slop, then it drags the map (the whole
 *   move, so the map stays under the finger).
 * - Two fingers: [TwoFingerGesture] decides once. Both fingers moving up or down together
 *   (side by side, same distance apart) tilt the map, 0.3 degrees per dp of the centroid's
 *   move, up = more tilt. Anything else pans by the centroid's move, zooms about the centroid
 *   and rotates about it (the map follows the fingers) once the twist passes 8 degrees.
 *   Three or more fingers pan and zoom only. A finger left after a pinch keeps dragging,
 *   with no slop.
 * - Last up after a one-finger drag: fling with the finger's velocity (px/s). The map ignores
 *   a slow release.
 * - Taps and long presses: [TapPolicy]. A double tap zooms in one level about the second tap, on
 *   its release; the others go to [taps].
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
    taps: MapTaps,
    doubleTapSlopPx: Float,
): Modifier = pointerInput(map, frames, taps, doubleTapSlopPx) {
    val policy = TapPolicy(
        viewConfiguration.touchSlop,
        doubleTapSlopPx,
        viewConfiguration.doubleTapTimeoutMillis,
        viewConfiguration.longPressTimeoutMillis,
    ) { taps.picks() }
    fun act(tap: MapTap?) {
        when (tap) {
            null -> Unit
            is MapTap.DoubleTap -> {
                map.animateZoomBy(2f, tap.at.x, tap.at.y)
                frames.requestFrame()
            }
            is MapTap.Tap, is MapTap.LongPress -> taps.onTap(tap)
        }
    }
    val maxFling = viewConfiguration.maximumFlingVelocity
    val pxPerDp = density

    awaitEachGesture {
        val down = awaitWith(policy, ::act) { awaitFirstDown(requireUnconsumed = false) }
        taps.touched()
        val stopsFling = map.isFlinging()
        map.stopMotion()
        frames.requestFrame()
        act(policy.down(down.uptimeMillis, down.position, stopsFling))

        val velocity = VelocityTracker()
        velocity.addPosition(down.uptimeMillis, down.position)
        var slop = Offset.Zero
        var dragging = false
        // A one-finger drag since the last change of finger count: only that can fling.
        var singleDrag = false
        var lastPosition = down.position
        // Two-finger gesture state; reset whenever the pressed pointers change.
        var twoFingers = TwoFingerGesture(viewConfiguration.touchSlop)
        var twoIds: Pair<PointerId, PointerId>? = null
        var start1 = Offset.Zero
        var start2 = Offset.Zero
        var startSpan = 1f
        var rotationTotal = 0f
        var lastTime = down.uptimeMillis

        while (true) {
            val event = awaitWith(policy, ::act) { awaitPointerEvent() }
            val pressed = event.changes.count { it.pressed }
            if (pressed == 0) {
                val up = event.changes.firstOrNull()
                if (up != null) {
                    // The system took the touch over (a swipe from the edge): no finger went up.
                    if (up.isConsumed) policy.noTap()
                    lastPosition = up.position
                    lastTime = up.uptimeMillis
                    // The release can carry a last move.
                    val delta = up.positionChange()
                    if (dragging && delta != Offset.Zero) {
                        map.pan(delta.x, delta.y, up.position.x, up.position.y)
                        frames.requestFrame()
                        up.consume()
                    }
                }
                break
            }
            if (pressed >= 2) {
                policy.noTap()
                dragging = true
                singleDrag = false
                velocity.resetTracking()
                val centroid = event.calculateCentroid(useCurrent = true)
                val fingers = event.changes.filter { it.pressed }
                val ids = fingers[0].id to fingers[1].id
                if (pressed == 2 && ids != twoIds) {
                    // A new pair of fingers: a new gesture.
                    twoIds = ids
                    twoFingers = TwoFingerGesture(viewConfiguration.touchSlop)
                    start1 = fingers[0].position
                    start2 = fingers[1].position
                    startSpan = (start2 - start1).getDistance().coerceAtLeast(1f)
                    rotationTotal = 0f
                } else if (pressed > 2) {
                    twoIds = null
                }
                val pan = event.calculatePan()
                if (pressed == 2) {
                    val p1 = fingers[0].position
                    val p2 = fingers[1].position
                    val line = p2 - p1
                    val rotation = event.calculateRotation()
                    rotationTotal += rotation
                    val modeBefore = twoFingers.mode
                    val spanRatio = line.getDistance() / startSpan
                    val mode = twoFingers.classify(
                        dy1 = p1.y - start1.y,
                        dy2 = p2.y - start2.y,
                        dx1 = p1.x - start1.x,
                        dx2 = p2.x - start2.x,
                        fingerAngleDeg = Math.toDegrees(atan2(line.y, line.x).toDouble()).toFloat(),
                        spanRatio = spanRatio,
                        rotationDeg = rotationTotal,
                    )
                    // The event that ends Undecided applies everything moved so far; later
                    // events apply their own increments.
                    val decidedNow = modeBefore == TwoFingerGesture.Mode.Undecided &&
                        mode != TwoFingerGesture.Mode.Undecided
                    val total = centroid - (start1 + start2) / 2f
                    val catchUp = if (decidedNow) {
                        twoFingers.catchUp(total.x, total.y, spanRatio, rotationTotal)
                    } else {
                        null
                    }
                    when (mode) {
                        TwoFingerGesture.Mode.Undecided -> {}
                        TwoFingerGesture.Mode.Tilt -> {
                            val dy = catchUp?.tiltDy ?: pan.y
                            if (dy != 0f) {
                                map.tiltBy(TwoFingerGesture.tiltDegrees(dy, pxPerDp))
                                frames.requestFrame()
                            }
                        }
                        TwoFingerGesture.Mode.PinchRotate -> {
                            val zoom = catchUp?.zoom ?: event.calculateZoom()
                            val move = if (catchUp != null) Offset(catchUp.panX, catchUp.panY) else pan
                            if (centroid != Offset.Unspecified) {
                                // Pan first, then zoom and rotate about the current centroid:
                                // the content that was under the previous centroid ends up
                                // under the current one.
                                if (move != Offset.Zero) map.pan(move.x, move.y, centroid.x, centroid.y)
                                if (zoom != 1f) map.zoomBy(zoom, centroid.x, centroid.y)
                                val turn = catchUp?.rotationDeg ?: twoFingers.rotationToApply(rotation)
                                if (turn != 0f) map.rotateBy(turn, centroid.x, centroid.y)
                                if (zoom != 1f || move != Offset.Zero || turn != 0f) frames.requestFrame()
                            }
                        }
                    }
                } else {
                    // Three or more fingers: pan and zoom only.
                    val zoom = event.calculateZoom()
                    if (centroid != Offset.Unspecified) {
                        if (pan != Offset.Zero) map.pan(pan.x, pan.y, centroid.x, centroid.y)
                        if (zoom != 1f) map.zoomBy(zoom, centroid.x, centroid.y)
                        if (zoom != 1f || pan != Offset.Zero) frames.requestFrame()
                    }
                }
                event.changes.forEach { if (it.positionChange() != Offset.Zero) it.consume() }
                continue
            }
            twoIds = null
            val change = event.changes.first { it.pressed }
            val delta = change.positionChange()
            policy.moved(change.position)
            velocity.addPosition(change.uptimeMillis, change.position)
            if (delta == Offset.Zero) continue
            if (!dragging) {
                slop += delta
                if (slop.getDistance() <= viewConfiguration.touchSlop) continue
                dragging = true
                map.pan(slop.x, slop.y, change.position.x, change.position.y)
            } else {
                map.pan(delta.x, delta.y, change.position.x, change.position.y)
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
        }
        act(policy.up(lastTime, lastPosition))
    }
}

/** What [block] waits for. If [policy] has something to say before that, [act] hears it in time. */
private suspend fun <T : Any> AwaitPointerEventScope.awaitWith(
    policy: TapPolicy,
    act: (MapTap?) -> Unit,
    block: suspend AwaitPointerEventScope.() -> T,
): T {
    val deadline = policy.deadline() ?: return block()
    withTimeoutOrNull(deadline - SystemClock.uptimeMillis(), block)?.let { return it }
    act(policy.time(deadline))
    return block()
}
