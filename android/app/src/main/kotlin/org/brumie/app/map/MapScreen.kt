// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.app.Activity
import android.view.SurfaceView
import android.view.ViewConfiguration
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import org.brumie.app.BuildConfig
import org.brumie.ffi.MapView
import org.brumie.ffi.PackHandle

/** Debug builds only: the map on screen, so instrumented tests can reach it. */
object MapDebug {
    @Volatile
    var current: MapView? = null
}

/**
 * The map of [handle], drawn by wgpu on a [SurfaceView], with its gestures.
 *
 * [overlays] is drawn on top of the gesture layer, so its controls stay tappable: the map only
 * gets the touches nothing above it takes. It receives the map and its [RenderThread] (to follow
 * a trip and ask for frames; both end with this composition), the frame stats overlay (debug builds;
 * draws nothing in release builds) to place where it fits, the [CoveredAreas] its other
 * elements mark with [coversMap] so map labels keep clear of them, and the [MapTaps] to set when
 * places can be picked on the map.
 */
@Composable
internal fun MapScreen(
    handle: PackHandle,
    modifier: Modifier = Modifier,
    overlays: @Composable (
        map: MapView,
        frames: RenderThread,
        frameStats: @Composable (Modifier) -> Unit,
        covered: CoveredAreas,
        taps: MapTaps,
    ) -> Unit = { _, _, _, _, _ -> },
) {
    key(handle) {
        val context = LocalContext.current
        val dark = isSystemInDarkTheme()
        val map = remember { MapView(handle, context.resources.displayMetrics.density, dark) }
        val renderThread = remember {
            RenderThread(map, (context as? Activity)?.let { RefreshRateVote(it) })
        }
        val covered = remember { CoveredAreas(renderThread::setCovered) }
        val taps = remember { MapTaps() }
        val doubleTapSlop = remember { ViewConfiguration.get(context).scaledDoubleTapSlop.toFloat() }
        DisposableEffect(Unit) {
            if (BuildConfig.DEBUG) MapDebug.current = map
            onDispose {
                if (BuildConfig.DEBUG && MapDebug.current === map) MapDebug.current = null
                renderThread.quit()
            }
        }
        LaunchedEffect(dark) { renderThread.setDark(dark) }
        Box(modifier.mapOriginFor(covered)) {
            // The surface fills the box (no fixed size), so its px are the gesture layer's px.
            AndroidView(
                factory = { ctx -> SurfaceView(ctx).apply { holder.addCallback(renderThread) } },
                modifier = Modifier.fillMaxSize(),
                onRelease = { view -> view.holder.removeCallback(renderThread) },
            )
            Box(Modifier.matchParentSize().mapGestures(map, renderThread, taps, doubleTapSlop))
            overlays(
                map,
                renderThread,
                { m -> FrameStatsOverlay(map, renderThread, m.coversMap(covered)) },
                covered,
                taps,
            )
        }
    }
}
