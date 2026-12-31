// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.annotation.StringRes
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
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

/** How long the notice of a failed toll switch stays. */
private const val NOTICE_MS = 4_000L

/**
 * The running trip of [session], over the map: turn card, then chip, toll switch and its notice
 * at the top, speed, attribution and the trip panel at the bottom. On a screen wider than high
 * the card and the panel share a column on the left, and the car sits in the middle of the map
 * beside it. [onEnded] once no trip runs any more. The screen stays on.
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
    // Why the last toll switch went back, for a short time, and which failure that is.
    var notice by remember(session) { mutableStateOf<Pair<UInt, Int>?>(null) }
    val ended by rememberUpdatedState(onEnded)

    fun show(now: TripSnapshot) {
        tollFailure(trip, now)?.let { notice = now.tollFailures to it }
        trip = now
    }
    LaunchedEffect(notice) {
        if (notice != null) {
            delay(NOTICE_MS)
            notice = null
        }
    }

    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(session, map, lifecycle) {
        // Not in the background: nothing is drawn there. The first read back is at once.
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                val now = session.snapshot()
                if (now == null) {
                    trip = null
                    ended()
                    break
                }
                show(now)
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
        session.snapshot()?.let(::show)
        frames.requestFrame()
    }
    DrivingLayout(
        shown,
        session,
        covered,
        attribution,
        notice = notice?.second,
        recenter = !following,
        onToggleTolls = {
            notice = null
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
        onPuckX = frames::setPuckX,
    )
}

@Composable
private fun DrivingLayout(
    trip: TripSnapshot,
    session: NavSession,
    covered: CoveredAreas,
    attribution: String,
    @StringRes notice: Int?,
    recenter: Boolean,
    onToggleTolls: () -> Unit,
    onRecenter: () -> Unit,
    onEnd: () -> Unit,
    onPuckX: (Double) -> Unit,
) {
    val colors = driveColors(isSystemInDarkTheme())
    val locale = LocalConfiguration.current.locales[0]
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    val insets = WindowInsets.safeDrawing
    val left = with(density) { insets.getLeft(this, direction).toDp() }
    val right = with(density) { insets.getRight(this, direction).toDp() }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth > maxHeight
        val free = maxWidth - left - right
        val column = if (wide) panelColumn(free) else 0.dp
        val puckX = if (wide) puckX(maxWidth, left + column, right) else 0.5
        LaunchedEffect(puckX) { onPuckX(puckX) }
        Box(Modifier.fillMaxSize().windowInsetsPadding(insets.only(WindowInsetsSides.Horizontal))) {
            // On a high screen the attribution wraps beside the puck, which is in the middle.
            val attributionWidth = if (wide) Dp.Infinity else free * 0.43f
            val sim: @Composable () -> Unit =
                { SimPanel(trip, session, colors, Modifier.coversMap(covered)) }
            val turn: @Composable (Modifier) -> Unit = { modifier ->
                Column(
                    modifier
                        .windowInsetsPadding(insets.only(WindowInsetsSides.Top))
                        .padding(if (wide) 9.dp else 15.dp),
                    verticalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    TurnCard(cardContent(trip), locale, Modifier.coversMap(covered), compact = wide)
                    Row(horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(9.dp)) {
                            thenTurn(trip)?.let {
                                ThenChip(it, trip.thenDistanceM, locale, Modifier.coversMap(covered))
                            }
                            notice?.let {
                                TripNotice(stringResource(it), colors, Modifier.coversMap(covered))
                            }
                            if (!wide) sim()
                        }
                        TollSwitch(trip.tollsAllowed, colors, onToggleTolls, Modifier.coversMap(covered))
                    }
                }
            }
            val status: @Composable () -> Unit = {
                StatusRow(trip, covered, attribution, attributionWidth, recenter, onRecenter)
            }
            if (wide) {
                // Everything to read or tap on the left; the road ahead of the car stays clear.
                turn(Modifier.align(Alignment.TopStart).width(column))
                TripPanel(
                    trip, colors, locale, onEnd,
                    Modifier.align(Alignment.BottomStart).width(column).coversMap(covered),
                    compact = true,
                )
                Box(
                    Modifier.align(Alignment.BottomEnd)
                        .padding(start = column)
                        .windowInsetsPadding(insets.only(WindowInsetsSides.Bottom)),
                ) { status() }
                Box(
                    Modifier.align(Alignment.TopEnd)
                        .windowInsetsPadding(insets.only(WindowInsetsSides.Top))
                        .padding(9.dp),
                ) { sim() }
            } else {
                turn(Modifier.align(Alignment.TopStart).fillMaxWidth())
                Column(Modifier.align(Alignment.BottomEnd).fillMaxWidth()) {
                    status()
                    TripPanel(trip, colors, locale, onEnd, Modifier.coversMap(covered))
                }
            }
        }
    }
}

/** Speed and limit at the start, recenter button and attribution at the end. */
@Composable
private fun StatusRow(
    trip: TripSnapshot,
    covered: CoveredAreas,
    attribution: String,
    attributionWidth: Dp,
    recenter: Boolean,
    onRecenter: () -> Unit,
) {
    val colors = driveColors(isSystemInDarkTheme())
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
}
