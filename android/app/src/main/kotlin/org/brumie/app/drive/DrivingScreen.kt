// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import org.brumie.app.map.CoveredAreas
import org.brumie.app.map.RenderThread
import org.brumie.app.map.coversMap
import org.brumie.app.nav.NavSession
import org.brumie.app.ui.Attribution
import org.brumie.ffi.MapView
import org.brumie.ffi.TripSnapshot

/** How often the trip is read. */
private const val REFRESH_MS = 250L

/**
 * The running trip of [session], over the map: turn card, then chip and toll switch at the top,
 * speed, attribution and the trip panel at the bottom. On a screen wider than high the two
 * groups sit side by side. [onEnded] once no trip runs any more. The screen stays on.
 */
@Composable
internal fun DrivingScreen(
    session: NavSession,
    map: MapView,
    frames: RenderThread,
    covered: CoveredAreas,
    attribution: String,
    onEnded: () -> Unit,
) {
    var trip by remember(session) { mutableStateOf(session.snapshot()) }
    // Assumed until the first frame of the trip has said so: the button must not flash.
    var following by remember(session) { mutableStateOf(true) }
    val ended by rememberUpdatedState(onEnded)

    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(session, map, lifecycle) {
        // Not in the background: nothing is drawn there. The first read back is at once.
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                trip = session.snapshot()
                if (trip == null) {
                    ended()
                    break
                }
                // Also brings follow mode back some time after a pan: that needs a frame.
                // Not `requestFrame`: a car standing still must not hold the fast refresh rate.
                frames.pollFrame()
                delay(REFRESH_MS)
                following = map.isFollowing()
            }
        }
    }

    val view = LocalView.current
    DisposableEffect(view) {
        view.keepScreenOn = true
        onDispose { view.keepScreenOn = false }
    }

    val shown = trip ?: return
    /** After a tap: shows what it changed without waiting for the next read. */
    fun refresh() {
        session.snapshot()?.let { trip = it }
        frames.requestFrame()
    }
    DrivingLayout(
        shown,
        session,
        covered,
        attribution,
        recenter = !following,
        onToggleTolls = {
            session.toggleTolls()
            refresh()
        },
        onRecenter = {
            map.recenter()
            following = true
            frames.requestFrame()
        },
        onEnd = {
            session.endTrip()
            frames.requestFrame()
            ended()
        },
    )
}

@Composable
private fun DrivingLayout(
    trip: TripSnapshot,
    session: NavSession,
    covered: CoveredAreas,
    attribution: String,
    recenter: Boolean,
    onToggleTolls: () -> Unit,
    onRecenter: () -> Unit,
    onEnd: () -> Unit,
) {
    val colors = driveColors(isSystemInDarkTheme())
    val locale = LocalConfiguration.current.locales[0]
    BoxWithConstraints(
        Modifier.fillMaxSize()
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)),
    ) {
        val wide = maxWidth > maxHeight
        val width = if (wide) 0.5f else 1f
        // The puck stays in the middle, just above the panel: on a high screen the attribution
        // wraps beside it.
        val attributionWidth = if (wide) Dp.Infinity else maxWidth * 0.43f
        Column(
            Modifier.align(Alignment.TopStart)
                .fillMaxWidth(width)
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
                .padding(15.dp),
            verticalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            TurnCard(cardContent(trip), locale, Modifier.coversMap(covered))
            Row(horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(9.dp)) {
                    thenTurn(trip)?.let {
                        ThenChip(it, trip.thenDistanceM, locale, Modifier.coversMap(covered))
                    }
                    SimPanel(trip, session, colors, Modifier.coversMap(covered))
                }
                TollSwitch(trip.tollsAllowed, colors, onToggleTolls, Modifier.coversMap(covered))
            }
        }
        Column(Modifier.align(Alignment.BottomEnd).fillMaxWidth(width)) {
            Row(
                Modifier.padding(start = 15.dp, bottom = 12.dp),
                verticalAlignment = Alignment.Bottom,
                horizontalArrangement = Arrangement.spacedBy(9.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    SpeedDisc(trip.speedKmh, colors, Modifier.coversMap(covered))
                    trip.speedLimitKmh?.let { LimitDisc(it, Modifier.coversMap(covered)) }
                }
                Column(
                    Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(9.dp),
                    horizontalAlignment = Alignment.End,
                ) {
                    if (recenter) {
                        RecenterButton(
                            colors,
                            onRecenter,
                            Modifier.padding(end = 15.dp).coversMap(covered),
                        )
                    }
                    Attribution(attribution, Modifier.widthIn(max = attributionWidth).coversMap(covered))
                }
            }
            TripPanel(trip, colors, locale, onEnd, Modifier.coversMap(covered))
        }
    }
}
