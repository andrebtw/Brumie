// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.layout.boundsInParent
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import org.brumie.app.R
import org.brumie.app.drive.TollSwitch
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.drive.resolve
import org.brumie.app.map.CoveredAreas
import org.brumie.app.map.MapTaps
import org.brumie.app.map.RenderThread
import org.brumie.app.map.coversMap
import org.brumie.app.nav.GoAction
import org.brumie.app.nav.GpsSource
import org.brumie.app.place.SheetButton
import org.brumie.app.place.hitTitle
import org.brumie.app.ui.GrabHandle
import org.brumie.app.ui.MapSheet
import org.brumie.app.ui.NavViolet
import org.brumie.app.ui.mapInsets
import org.brumie.app.ui.mutedText
import org.brumie.ffi.MapView

/** How often the selector looks for the position it waits for. */
private const val WAIT_POLL_MS = 500L

/**
 * The route selector over the map: the ends of the trip and what routes may use at the top, the
 * routes and Start in the sheet. On a screen wider than high all of it is in the sheet, laid out
 * lower so that a whole route card shows under the ends: see [EndField] and [TripControls].
 */
@Composable
internal fun RouteScreen(
    planner: RoutePlanner,
    go: GoAction,
    map: MapView,
    frames: RenderThread,
    gps: GpsSource,
    covered: CoveredAreas,
    taps: MapTaps,
    attribution: String,
    onField: (Field) -> Unit,
) {
    var showsOptions by remember { mutableStateOf(false) }
    if (showsOptions) BackHandler { showsOptions = false }
    // Location may have been permitted in the settings, or for the other end.
    LifecycleStartEffect(planner) {
        planner.look()
        onStopOrDispose {}
    }
    val locationOff = waitForPosition(planner, gps)

    val onOptions = { showsOptions = !showsOptions }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth > maxHeight
        /** The lower edge of what lies at the top of a high screen, px. */
        var topEdge by remember(wide) { mutableFloatStateOf(0f) }
        MapSheet(
            covered,
            attribution,
            coveredTop = { topEdge },
            refit = planner.fitKey(showsOptions),
            onFree = { free ->
                if (free.bottom > free.top && planner.wantsFit(taps.touches)) {
                    map.fitPlan(free)
                    frames.requestFrame()
                }
            },
        ) {
            if (!wide) GrabHandle()
            if (showsOptions) {
                RouteOptionsPanel(planner.options, planner::setOptions, onClose = { showsOptions = false })
            } else {
                Column(
                    Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    if (wide) {
                        TripEnds(planner, enabled = !go.busy, compact = true, onField)
                    }
                    Routes(planner, enabled = !go.busy, locationOff)
                    // Below: it would push the first card out of sight.
                    if (wide) StartNote(planner, go)
                }
                if (wide) {
                    TripControls(planner, enabled = !go.busy, compact = true, onOptions, Modifier.padding(top = 9.dp)) {
                        StartButton(planner, go, Modifier.weight(1f))
                    }
                } else {
                    StartNote(planner, go, Modifier.padding(top = 9.dp))
                    StartButton(planner, go, Modifier.padding(top = 9.dp).fillMaxWidth())
                }
            }
        }
        if (!wide) {
            Surface(
                Modifier
                    .windowInsetsPadding(mapInsets.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
                    .padding(horizontal = 12.dp, vertical = 9.dp)
                    .fillMaxWidth()
                    .onGloballyPositioned { topEdge = it.boundsInParent().bottom }
                    .coversMap(covered),
                shape = RoundedCornerShape(24.dp),
                color = driveColors(isSystemInDarkTheme()).panel,
                contentColor = driveColors(isSystemInDarkTheme()).text,
                shadowElevation = 4.dp,
            ) {
                Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(9.dp)) {
                    TripEnds(planner, enabled = !go.busy, compact = false, onField)
                    TripControls(planner, enabled = !go.busy, compact = false, onOptions)
                }
            }
        }
    }
}

/**
 * Has [planner] look again while it waits for a position. Whether location is switched off, so
 * that none can come.
 */
@Composable
private fun waitForPosition(planner: RoutePlanner, gps: GpsSource): Boolean {
    var off by remember { mutableStateOf(false) }
    if (planner.waiting) {
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(planner, lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    off = !gps.locationOn
                    planner.look()
                    delay(WAIT_POLL_MS)
                }
            }
        }
    }
    return off
}

/** The routes, or in their place what they wait for or why there are none. */
@Composable
private fun Routes(planner: RoutePlanner, enabled: Boolean, locationOff: Boolean) {
    if (planner.cards.isNotEmpty()) {
        RouteCards(planner.cards, planner.selected, enabled, planner::select)
        return
    }
    val line = when {
        planner.waiting && locationOff -> R.string.gps_off
        planner.computing -> R.string.search_planning
        else -> planner.message
    }
    if (line != null) {
        Text(stringResource(line), Modifier.testTag("route_message"), style = driveText(19.5.sp))
    }
}

/** Why the trip cannot start or has not, if that is not said elsewhere. */
@Composable
private fun StartNote(planner: RoutePlanner, go: GoAction, modifier: Modifier = Modifier) {
    val blocker = planner.startBlocker
    // What else can be missing is said in place of the routes, or by the empty field.
    val line = blocker?.takeIf { it == R.string.route_start_needs_location }
        // Replaced by other routes: those are on their way.
        ?: go.message.takeIf { blocker == null && it != R.string.nav_err_superseded }
    if (line != null) {
        Text(
            stringResource(line),
            modifier,
            color = mutedText(isSystemInDarkTheme()),
            style = driveText(16.5.sp),
        )
    }
}

@Composable
private fun StartButton(planner: RoutePlanner, go: GoAction, modifier: Modifier) {
    SheetButton(
        stringResource(R.string.route_start), NavViolet, Color.White,
        enabled = planner.startBlocker == null && !go.busy, onClick = go.run,
        modifier.testTag("route_start"),
    )
}

/** From and To, each a button that opens its search, and ⇅. */
@Composable
private fun TripEnds(planner: RoutePlanner, enabled: Boolean, compact: Boolean, onField: (Field) -> Unit) {
    val colors = driveColors(isSystemInDarkTheme())
    val swap = stringResource(R.string.route_swap)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp)) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(7.5.dp)) {
            EndField(Field.FROM, planner.from, R.string.route_from, R.string.route_choose_from, "route_from", enabled, compact, onField)
            EndField(Field.TO, planner.to, R.string.route_to, R.string.route_choose_to, "route_to", enabled, compact, onField)
        }
        Surface(
            planner::swap,
            Modifier.size(48.dp).testTag("route_swap").semantics { contentDescription = swap },
            enabled = enabled,
            shape = CircleShape,
            color = colors.badge,
            contentColor = colors.accent,
        ) {
            Icon(painterResource(R.drawable.ic_swap), null, Modifier.padding(11.dp))
        }
    }
}

/** What an end is set to, under its label; [compact]: beside it. */
@Composable
private fun EndField(
    field: Field,
    end: RouteEnd?,
    @StringRes label: Int,
    @StringRes hint: Int,
    tag: String,
    enabled: Boolean,
    compact: Boolean,
    onField: (Field) -> Unit,
) {
    val dark = isSystemInDarkTheme()
    val colors = driveColors(dark)
    val muted = mutedText(dark)
    val shape = RoundedCornerShape(15.dp)
    Row(
        Modifier
            .fillMaxWidth()
            .testTag(tag)
            .clip(shape)
            .border(1.5.dp, if (dark) Color(0xFF3A404A) else Color(0xFFE3E0EF), shape)
            .clickable(enabled, role = Role.Button) { onField(field) }
            .heightIn(min = 48.dp)
            .padding(horizontal = 13.5.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        EndMark(field, if (field == Field.FROM) colors.accent else colors.text)
        val name: @Composable (Modifier) -> Unit = { modifier ->
            Text(
                when (end) {
                    null -> stringResource(hint)
                    RouteEnd.MyLocation -> stringResource(R.string.route_my_location)
                    is RouteEnd.Picked -> hitTitle(end.hit).resolve()
                },
                modifier,
                color = if (end == null) muted else colors.text,
                style = driveText(19.5.sp),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        val title: @Composable () -> Unit = {
            Text(stringResource(label), color = muted, style = driveText(15.sp), maxLines = 1)
        }
        if (compact) {
            title()
            name(Modifier.weight(1f))
        } else {
            Column(Modifier.weight(1f)) {
                title()
                name(Modifier)
            }
        }
    }
}

/** A disc for the start, a diamond for the destination. */
@Composable
private fun EndMark(field: Field, color: Color) {
    Canvas(Modifier.size(13.dp)) {
        when (field) {
            Field.FROM -> drawCircle(color)
            Field.TO -> {
                val (w, h) = size
                val diamond = Path().apply {
                    moveTo(w / 2, 0f)
                    lineTo(w, h / 2)
                    lineTo(w / 2, h)
                    lineTo(0f, h / 2)
                    close()
                }
                drawPath(diamond, color)
            }
        }
    }
}

/** ⚙, the toll switch and the vehicle, then [end]. [compact]: the vehicle is only its icon. */
@Composable
private fun TripControls(
    planner: RoutePlanner,
    enabled: Boolean,
    compact: Boolean,
    onOptions: () -> Unit,
    modifier: Modifier = Modifier,
    end: @Composable RowScope.() -> Unit = {},
) {
    val colors = driveColors(isSystemInDarkTheme())
    val name = stringResource(R.string.route_options)
    val active = stringResource(R.string.route_avoid_highways)
    val car = stringResource(R.string.route_car)
    val options = planner.options
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp)) {
        Surface(
            onOptions,
            Modifier.size(60.dp).testTag("route_options").semantics {
                contentDescription = name
                if (!options.highwaysAllowed) stateDescription = active
            },
            enabled = enabled,
            shape = RoundedCornerShape(18.dp),
            color = colors.badge,
            contentColor = colors.text,
        ) {
            Box {
                Icon(painterResource(R.drawable.ic_options), null, Modifier.align(Alignment.Center).size(30.dp))
                if (!options.highwaysAllowed) {
                    Box(
                        Modifier.align(Alignment.TopEnd).padding(9.dp).size(10.dp)
                            .background(colors.accent, CircleShape),
                    )
                }
            }
        }
        TollSwitch(
            options.tollsAllowed,
            colors,
            onToggle = { planner.setOptions(options.copy(tollsAllowed = !options.tollsAllowed)) },
            Modifier.testTag("route_tolls"),
            avoided = colors.badge,
            enabled = enabled,
        )
        Row(
            Modifier
                .background(colors.badge, RoundedCornerShape(18.dp))
                .heightIn(min = 60.dp)
                .padding(horizontal = 15.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            Icon(painterResource(R.drawable.ic_car), car.takeIf { compact }, Modifier.size(27.dp))
            if (!compact) {
                Text(
                    car,
                    style = driveText(19.5.sp, FontWeight.SemiBold),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        end()
    }
}

/** Says how to pick a point on the map, which stays free. Back cancels. */
@Composable
internal fun PickPointScreen(covered: CoveredAreas, attribution: String) {
    MapSheet(covered, attribution) {
        Text(
            stringResource(R.string.route_long_press),
            Modifier.testTag("pick_point"),
            style = driveText(19.5.sp),
        )
    }
}
