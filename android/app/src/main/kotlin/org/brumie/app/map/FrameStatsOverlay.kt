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
import java.util.Locale
import kotlinx.coroutines.delay
import org.brumie.app.BuildConfig
import org.brumie.ffi.FrameStats
import org.brumie.ffi.MapView

/** How often the overlay reads the stats. */
private const val REFRESH_MS = 250L

/**
 * Debug builds only: frame rate, 95th percentile frame interval and 95th percentile time spent
 * in `renderFrame`, over the last 120 frames. Timings only, nothing about what is on the map.
 *
 * It reads the stats 4 times a second without waiting for the render thread and never asks
 * for a frame, so a still map stays still (the text then stops changing).
 */
@Composable
fun FrameStatsOverlay(map: MapView, modifier: Modifier = Modifier) {
    if (!BuildConfig.DEBUG) return
    var text by remember(map) { mutableStateOf(format(map.frameStats())) }
    LaunchedEffect(map) {
        while (true) {
            delay(REFRESH_MS)
            text = format(map.frameStats())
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
    String.format(Locale.ROOT, "%.0f fps · p95 %.1f ms · cpu %.1f ms", s.fps, s.p95IntervalMs, s.p95RenderMs)
