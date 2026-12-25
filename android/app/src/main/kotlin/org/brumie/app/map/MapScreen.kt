// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.view.SurfaceView
import androidx.compose.foundation.isSystemInDarkTheme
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

/** The map of [handle], drawn by wgpu on a [SurfaceView]. Compose content can sit on top. */
@Composable
fun MapScreen(handle: PackHandle, modifier: Modifier = Modifier) {
    key(handle) {
        val context = LocalContext.current
        val dark = isSystemInDarkTheme()
        val map = remember { MapView(handle, context.resources.displayMetrics.density, dark) }
        val renderThread = remember { RenderThread(map) }
        DisposableEffect(Unit) {
            if (BuildConfig.DEBUG) MapDebug.current = map
            onDispose {
                if (BuildConfig.DEBUG && MapDebug.current === map) MapDebug.current = null
                renderThread.quit()
            }
        }
        LaunchedEffect(dark) { renderThread.setDark(dark) }
        AndroidView(
            factory = { ctx -> SurfaceView(ctx).apply { holder.addCallback(renderThread) } },
            modifier = modifier,
            onRelease = { view -> view.holder.removeCallback(renderThread) },
        )
    }
}
