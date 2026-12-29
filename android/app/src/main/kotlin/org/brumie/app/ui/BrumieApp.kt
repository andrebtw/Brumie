// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.TextButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.brumie.app.BuildConfig
import org.brumie.app.R
import org.brumie.app.drive.DrivingScreen
import org.brumie.app.map.CoveredAreas
import org.brumie.app.map.MapScreen
import org.brumie.app.map.coversMap
import org.brumie.app.nav.GpsSource
import org.brumie.app.nav.NavSession
import org.brumie.app.pack.PackStore
import org.brumie.app.pack.messageRes
import org.brumie.app.search.PlaceSheet
import org.brumie.app.search.SearchPill
import org.brumie.app.search.SearchScreen
import org.brumie.app.search.SearchState
import org.brumie.ffi.MapView
import org.brumie.ffi.Navigator
import org.brumie.ffi.PackHandle
import org.brumie.ffi.PackInfo
import org.brumie.ffi.PackOpenException
import org.brumie.ffi.openPack

private sealed interface PackState {
    data object Loading : PackState
    data object None : PackState
    data class Ready(val handle: PackHandle) : PackState
}

/** No pack: the pack screen. A verified pack: the map screen. */
@Composable
fun BrumieApp() {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val store = remember { PackStore(File(context.filesDir, "packs")) { f -> openPack(f.path) } }

    var state by remember { mutableStateOf<PackState>(PackState.Loading) }
    var progress by remember { mutableStateOf<PackProgress?>(null) }
    var error by remember { mutableStateOf<Int?>(null) }

    LaunchedEffect(Unit) {
        val handle = withContext(Dispatchers.IO) { store.current() }
        state = if (handle != null) PackState.Ready(handle) else PackState.None
    }
    DisposableEffect(Unit) {
        onDispose { (state as? PackState.Ready)?.handle?.close() }
    }

    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        error = null
        progress = PackProgress(0, null)
        scope.launch {
            try {
                val opened = withContext(Dispatchers.IO) {
                    val resolver = context.contentResolver
                    val size = resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use {
                        if (it.moveToFirst() && !it.isNull(0)) it.getLong(0) else null
                    }
                    val input = resolver.openInputStream(uri) ?: throw IOException("no stream")
                    input.use { store.install(it) { copied -> progress = PackProgress(copied, size) } }
                }
                (state as? PackState.Ready)?.handle?.close()
                state = PackState.Ready(opened)
            } catch (e: PackOpenException) {
                error = e.messageRes()
            } catch (_: Exception) {
                error = R.string.err_io
            } finally {
                progress = null
            }
        }
    }
    val pick = { picker.launch(arrayOf("*/*")) }

    when (val s = state) {
        PackState.Loading -> Unit
        // Checking a new file shows progress. A rejected file over a good pack keeps the map
        // (the old pack stays in use) and shows the reason in a dismissible banner.
        is PackState.Ready -> if (progress != null) {
            PackScreen(progress, null, onPick = pick)
        } else {
            MapWithOverlays(s.handle, error, onDismissError = { error = null }, onChange = pick)
        }
        PackState.None -> PackScreen(progress, error, onPick = pick)
    }
}

/** GPS fixes are asked for this often: during a trip, and while the app is only on screen. */
private const val GPS_TRIP_MS = 1000L
private const val GPS_IDLE_MS = 5000L

/**
 * The map of [handle], full screen, with its navigator and what the current [Screen] draws over
 * it. Navigator, trip and screen end with the pack. Labels keep clear of the overlays and of
 * the status bar.
 */
@Composable
private fun MapWithOverlays(
    handle: PackHandle,
    @StringRes error: Int?,
    onDismissError: () -> Unit,
    onChange: () -> Unit,
) {
    val info = remember(handle) { handle.info() }
    // Test tags become resource ids, for tests and adb scripts.
    val tags = Modifier.semantics { testTagsAsResourceId = true }
    MapScreen(handle, Modifier.fillMaxSize().then(tags)) { map, frames, frameStats, covered ->
        val context = LocalContext.current
        val navigator = remember { Navigator(handle) }
        val session = remember { NavSession(navigator) { navigator.close() } }
        val gps = remember { GpsSource(context, session::onFix) }
        var screen by remember { mutableStateOf<Screen>(Screen.Browsing) }
        var simulated by remember { mutableStateOf(false) }
        // +1 when the user grants the permission: starts the GPS that could not start before.
        var grants by remember { mutableIntStateOf(0) }

        DisposableEffect(Unit) {
            map.setNavigator(navigator)
            onDispose { session.close(stopGps = gps::stop, detachMap = { map.detachNavigator() }) }
        }
        // While the app is visible, off when it is not. Coming back also picks up a permission
        // granted in the settings.
        val interval = if (screen == Screen.Driving) GPS_TRIP_MS else GPS_IDLE_MS
        LifecycleStartEffect(session, interval, grants) {
            gps.start(interval)
            onStopOrDispose { gps.stop() }
        }
        BackHandler(enabled = screen.back() != null) { screen.back()?.let { screen = it } }

        Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).coversMap(covered))
        when (val s = screen) {
            Screen.Browsing -> BrowsingOverlays(
                info, error, onDismissError, onChange, simulated, { simulated = it },
                onSearch = { screen = Screen.Searching(SearchState(map.center())) },
                frameStats, covered,
            )
            is Screen.Searching -> SearchScreen(
                s.search, session, onPick = { screen = Screen.Place(s.search, it) },
            )
            is Screen.Place -> Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Bottom) {
                Attribution(info.attribution, Modifier.align(Alignment.End).coversMap(covered))
                PlaceSheet(
                    s.hit, session, gps,
                    simulateFrom = { if (BuildConfig.DEBUG && simulated) map.center() else null },
                    onPermission = { grants++ },
                    onStarted = {
                        // Follow the car even if the map was moved before.
                        map.recenter()
                        frames.requestFrame()
                        screen = Screen.Driving
                    },
                    Modifier.coversMap(covered),
                )
            }
            Screen.Driving -> DrivingScreen(
                session, map, frames, covered, info.attribution,
                onEnded = { screen = Screen.Browsing },
            )
        }
    }
}

/** The map lets go of its navigator; a map that is already closed has. */
private fun MapView.detachNavigator() {
    try {
        setNavigator(null)
    } catch (_: IllegalStateException) {
        // Closed first.
    }
}

/**
 * Status chip and pack button (top left), simulated drive switch and frame stats (debug
 * builds), Search pill (bottom) and attribution (bottom right, above the pill).
 */
@Composable
private fun BrowsingOverlays(
    info: PackInfo,
    @StringRes error: Int?,
    onDismissError: () -> Unit,
    onChange: () -> Unit,
    simulated: Boolean,
    onSimulated: (Boolean) -> Unit,
    onSearch: () -> Unit,
    frameStats: @Composable (Modifier) -> Unit,
    covered: CoveredAreas,
) {
    Box(Modifier.fillMaxSize().safeDrawingPadding()) {
        Column(Modifier.align(Alignment.TopStart).fillMaxWidth().padding(8.dp)) {
            PackStatusChip(info, Modifier.coversMap(covered))
            Row(verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = onChange, modifier = Modifier.coversMap(covered)) {
                    Text(stringResource(R.string.pack_change))
                }
                if (BuildConfig.DEBUG) SimSwitch(simulated, onSimulated, Modifier.coversMap(covered))
            }
            Box(Modifier.align(Alignment.End)) { frameStats(Modifier) }
        }
        Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {
            if (error != null) {
                ErrorBanner(
                    error, onDismissError,
                    Modifier.align(Alignment.CenterHorizontally)
                        .padding(bottom = 16.dp, start = 16.dp, end = 16.dp)
                        .coversMap(covered),
                )
            }
            Attribution(info.attribution, Modifier.align(Alignment.End).coversMap(covered))
            SearchPill(onSearch, Modifier.padding(12.dp).coversMap(covered))
        }
    }
}

/** Debug builds: Go starts a simulated drive from the map's center. */
@Composable
private fun SimSwitch(on: Boolean, onChange: (Boolean) -> Unit, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(12.dp),
        color = MaterialTheme.colorScheme.surface.copy(alpha = 0.9f),
    ) {
        Row(
            Modifier.testTag("sim_switch")
                .toggleable(on, role = Role.Switch, onValueChange = onChange)
                .padding(horizontal = 12.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(stringResource(R.string.sim_switch), style = MaterialTheme.typography.labelLarge)
            Switch(checked = on, onCheckedChange = null)
        }
    }
}

@Composable
private fun ErrorBanner(@StringRes error: Int, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(12.dp),
        color = MaterialTheme.colorScheme.errorContainer,
        contentColor = MaterialTheme.colorScheme.onErrorContainer,
    ) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(error), Modifier.weight(1f, fill = false))
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.action_dismiss)) }
        }
    }
}
