// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.brumie.app.BuildConfig
import org.brumie.app.R
import org.brumie.app.drive.DrivingScreen
import org.brumie.app.map.MapScreen
import org.brumie.app.map.MapTap
import org.brumie.app.map.coversMap
import org.brumie.app.nav.GpsSource
import org.brumie.app.nav.NavSession
import org.brumie.app.nav.rememberGoAction
import org.brumie.app.pack.PackStore
import org.brumie.app.pack.messageRes
import org.brumie.app.place.CategoryBar
import org.brumie.app.place.PlaceSheet
import org.brumie.app.search.SearchScreen
import org.brumie.app.search.SearchState
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.InternalException
import org.brumie.ffi.MapHit
import org.brumie.ffi.MapPin
import org.brumie.ffi.MapView
import org.brumie.ffi.Navigator
import org.brumie.ffi.PackHandle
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

/** The browsing map is looked at this often without a fix: a position grows old, then grey. */
private const val BROWSE_POLL_MS = 5000L

/** The camera shows this many places of a category; the others have a pin too. */
private const val FITTED_PINS = 10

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
    MapScreen(handle, Modifier.fillMaxSize().then(tags)) { map, frames, frameStats, covered, taps ->
        val context = LocalContext.current
        val haptics = LocalHapticFeedback.current
        val scope = rememberCoroutineScope()
        val navigator = remember { Navigator(handle) }
        val session = remember { NavSession(navigator) { navigator.close() } }
        val gps = remember {
            GpsSource(context) {
                session.onFix(it)
                frames.pollFrame()
            }
        }
        var screen by remember { mutableStateOf<Screen>(Screen.Browsing) }
        // What a tap on the map found is still being looked up.
        var lookup by remember { mutableStateOf<Job?>(null) }
        var simulated by remember { mutableStateOf(false) }
        // Where the user left the plain map: a simulated drive starts there, since the map has
        // moved to the place meanwhile.
        var simulatedStart by remember { mutableStateOf<GeoPoint?>(null) }
        // +1 when the user grants the permission: starts the GPS that could not start before.
        var grants by remember { mutableIntStateOf(0) }

        /** Every change of screen: what was looked up for the one before is dropped. */
        fun open(next: Screen) {
            lookup?.cancel()
            if (screen == Screen.Browsing) simulatedStart = map.center()
            screen = next
        }

        fun lookUp(find: suspend () -> Screen?) {
            lookup?.cancel()
            lookup = scope.launch { find()?.let(::open) }
        }

        fun onMapTap(tap: MapTap) {
            val from = screen
            when (tap) {
                is MapTap.Tap -> lookUp {
                    when (val hit = map.hitAt(tap.at)) {
                        is MapHit.Pin -> from.pinned?.hits?.getOrNull(hit.index.toInt())?.let(from::place)
                        is MapHit.Label -> session.describe(hit.label, map.center())?.let(from::place)
                        // Beside the place: its sheet closes.
                        null -> if (from is Screen.Place) from.map() else null
                    }
                }
                is MapTap.LongPress -> map.pointAt(tap.at.x, tap.at.y)?.let { at ->
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    lookUp { session.point(at, map.center())?.let(from::place) }
                }
                is MapTap.DoubleTap -> Unit
            }
        }

        DisposableEffect(Unit) {
            map.setNavigator(navigator)
            taps.picks = { screen.takesTaps }
            taps.onTap = ::onMapTap
            onDispose { session.close(stopGps = gps::stop, detachMap = { map.detachNavigator() }) }
        }
        // While the app is visible, off when it is not. Coming back also picks up a permission
        // granted in the settings.
        val interval = if (screen == Screen.Driving) GPS_TRIP_MS else GPS_IDLE_MS
        LifecycleStartEffect(session, interval, grants) {
            gps.start(interval)
            onStopOrDispose { gps.stop() }
        }
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        if (screen.takesTaps) {
            LaunchedEffect(lifecycle) {
                lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                    while (true) {
                        delay(BROWSE_POLL_MS)
                        frames.pollFrame()
                    }
                }
            }
        }
        val pinned = screen.pinned
        LaunchedEffect(pinned) {
            map.showPins(pinned?.hits.orEmpty().map { MapPin(it.place, it.icon) })
            frames.requestFrame()
        }
        val place = (screen as? Screen.Place)?.hit?.place
        LaunchedEffect(place) {
            map.showPoint(place)
            frames.requestFrame()
        }
        BackHandler(enabled = screen.back() != null) { screen.back()?.let(::open) }

        Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).coversMap(covered))
        // Another place or category starts anew: nothing of the sheet before is left.
        key(screen) {
            when (val s = screen) {
                Screen.Browsing -> BrowsingScreen(
                    map, frames, session, gps, covered, taps, info, error, onDismissError, onChange,
                    simulated, { simulated = it },
                    onPermission = { grants++ },
                    // A drag may ask twice.
                    onSearch = {
                        if (screen == s) open(Screen.Searching(SearchState(map.center()), SearchTarget.PlaceSheet))
                    },
                    frameStats,
                )
                is Screen.Searching -> SearchScreen(
                    s.search, session,
                    onHit = { hit ->
                        when (s.target) {
                            SearchTarget.PlaceSheet -> open(Screen.Place(hit, s))
                        }
                    },
                    // Looked up meanwhile: a place may have been picked first.
                    onCategory = { id, hits ->
                        if (screen == s) open(Screen.Category(id, hits, s, s.search.center))
                    },
                )
                is Screen.Category -> CategoryBar(
                    s, onClose = { open(Screen.Browsing) }, covered, info.attribution,
                    onFree = { free ->
                        if (s.hits.isNotEmpty()) {
                            val nearest = s.hits.take(FITTED_PINS).map { it.place }
                            map.fit(nearest + session.reference(s.center), free)
                            frames.requestFrame()
                        }
                    },
                )
                is Screen.Place -> PlaceSheet(
                    s.hit,
                    rememberGoAction(
                        session, gps,
                        simulateFrom = { if (BuildConfig.DEBUG && simulated) simulatedStart else null },
                        onPermission = { grants++ },
                        onStarted = {
                            // Follow the car even if the map was moved before.
                            map.recenter()
                            frames.requestFrame()
                            open(Screen.Driving)
                        },
                    ) { from -> session.go(from, s.hit.place, simulated = from != null) },
                    // The route selector comes with Task 11.
                    onDirections = null,
                    covered, info.attribution,
                    onFree = { free ->
                        map.goTo(s.hit.place, free)
                        frames.requestFrame()
                    },
                )
                Screen.Driving -> DrivingScreen(
                    session, map, frames, covered, info.attribution,
                    onEnded = { open(Screen.Browsing) },
                )
            }
        }
    }
}

/** What is at [at] on the map; nothing once it is closed. Waits for a frame, off the UI thread. */
private suspend fun MapView.hitAt(at: Offset): MapHit? = withContext(Dispatchers.Default) {
    try {
        hitTest(at.x, at.y)
    } catch (_: IllegalStateException) {
        null
    } catch (_: InternalException) {
        // A panic: dropped without a trace, as in [NavSession].
        null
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
