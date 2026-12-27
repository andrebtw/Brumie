// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import java.util.Locale
import kotlinx.coroutines.delay
import org.brumie.app.BuildConfig
import org.brumie.ffi.FrameStats
import org.brumie.ffi.MapView

/** How often the overlay reads the stats. */
private const val REFRESH_MS = 250L

/**
 * Debug builds only: frame rate, 95th percentile frame interval and 95th percentile time spent
 * in `renderFrame` and in label placement, over the last 120 frames. Timings only, nothing about
 * what is on the map.
 *
 * It checks 4 times a second while the activity is resumed and reads the stats (without
 * waiting for the render thread) only if a frame ran since the last read. It never asks for a
 * frame, so a still map stays still and the text stops changing.
 */
@Composable
fun FrameStatsOverlay(map: MapView, frames: RenderThread, modifier: Modifier = Modifier) {
    if (!BuildConfig.DEBUG) return
    var text by remember(map) { mutableStateOf(format(map.frameStats())) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(map, lifecycle) {
        // Only while the screen is in front: no polling in the background.
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            var seen = -1L
            while (true) {
                // The stats only change when a frame runs: skip the native call while still.
                val count = frames.frameCount
                if (count != seen) {
                    seen = count
                    text = format(map.frameStats())
                }
                delay(REFRESH_MS)
            }
        }
    }
    Text(
        text,
        modifier
            .background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(6.dp))
            .padding(horizontal = 6.dp, vertical = 2.dp),
        color = Color.White,
        style = MaterialTheme.typography.labelSmall,
    )
}

private fun format(s: FrameStats): String =
    String.format(
        Locale.ROOT,
        "%.0f fps · p95 %.1f ms · cpu %.1f ms · labels %.1f ms",
        s.fps,
        s.p95IntervalMs,
        s.p95RenderMs,
        s.p95LabelMs,
    )
