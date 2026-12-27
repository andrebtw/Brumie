// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow

/**
 * The UI drawn over the map (status bar, buttons, attribution), so map labels keep clear of it.
 *
 * Each covering element reports its window bounds; [onChange] gets every non-empty one in the
 * map's px (relative to [mapOrigin]), rounded out to whole px, in the order the elements first
 * reported, and only when that list changed. Main thread only.
 */
class CoveredAreas(private val onChange: (List<Rect>) -> Unit) {
    private val inWindow = LinkedHashMap<Any, Rect>()
    private var origin = Offset.Zero
    private var sent: List<Rect>? = null

    /** The map's top-left corner in the window. */
    fun mapOrigin(origin: Offset) {
        this.origin = origin
        publish()
    }

    fun put(key: Any, boundsInWindow: Rect) {
        inWindow[key] = boundsInWindow
        publish()
    }

    fun remove(key: Any) {
        if (inWindow.remove(key) != null) publish()
    }

    private fun publish() {
        val rects = inWindow.values
            .filter { it.width > 0f && it.height > 0f }
            .map {
                Rect(
                    kotlin.math.floor(it.left - origin.x),
                    kotlin.math.floor(it.top - origin.y),
                    kotlin.math.ceil(it.right - origin.x),
                    kotlin.math.ceil(it.bottom - origin.y),
                )
            }
        if (rects != sent) {
            sent = rects
            onChange(rects)
        }
    }
}

/** This element covers the map: labels keep clear of its bounds while it is shown. */
fun Modifier.coversMap(areas: CoveredAreas): Modifier = composed {
    val key = remember { Any() }
    DisposableEffect(areas) { onDispose { areas.remove(key) } }
    onGloballyPositioned { areas.put(key, it.boundsInWindow()) }
}

/** Reports the map's position in the window to [areas]; put it on the map's own box. */
fun Modifier.mapOriginFor(areas: CoveredAreas): Modifier =
    onGloballyPositioned { areas.mapOrigin(it.positionInWindow()) }
