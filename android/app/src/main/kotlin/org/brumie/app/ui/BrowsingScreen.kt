// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import org.brumie.app.R
import org.brumie.app.drive.ManeuverIcon
import org.brumie.app.drive.RecenterButton
import org.brumie.app.drive.TurnGlyph
import org.brumie.app.drive.TurnShape
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.drive.panelColumn
import org.brumie.app.map.CoveredAreas
import org.brumie.app.map.MapTaps
import org.brumie.app.map.RenderThread
import org.brumie.app.map.coversMap
import org.brumie.app.nav.GpsSource
import org.brumie.app.nav.NavSession
import org.brumie.app.nav.rememberLocationRequest
import org.brumie.ffi.MapView
import org.brumie.ffi.PackInfo
import org.brumie.ffi.ScreenRect

/** The sheet is dragged up at least this far to open the search. */
private val OPEN_DRAG = 24.dp

/** What is left of the map, attribution included, between the sheet and what covers the top. */
private val LEAST_MAP = 72.dp

/** The recenter button looks for a fresh position this often, for 30 s on screen. */
private const val RECENTER_POLL_MS = 250L
private const val RECENTER_LOOKS = 120

/** Second lines: distances, streets. */
internal fun mutedText(dark: Boolean): Color = if (dark) Color(0xFFA9B0BB) else Color(0xFF6B717C)

/**
 * The system bars and the cutout. Not the keyboard: what lies over the map would jump while the
 * search's keyboard goes away.
 */
internal val mapInsets: WindowInsets
    @Composable get() = WindowInsets.systemBars.union(WindowInsets.displayCutout)

/**
 * The plain map: menu button (top left), recenter button and attribution above the sheet with
 * the Search bar, which opens the search when tapped or dragged up, and ↱, which opens the route
 * selector.
 */
@Composable
internal fun BrowsingScreen(
    map: MapView,
    frames: RenderThread,
    session: NavSession,
    gps: GpsSource,
    covered: CoveredAreas,
    taps: MapTaps,
    info: PackInfo,
    @StringRes error: Int?,
    onDismissError: () -> Unit,
    onChangePack: () -> Unit,
    simulated: Boolean,
    onSimulated: (Boolean) -> Unit,
    onPermission: () -> Unit,
    onSearch: () -> Unit,
    onRoutes: () -> Unit,
    frameStats: @Composable (Modifier) -> Unit,
) {
    val colors = driveColors(isSystemInDarkTheme())
    var menu by remember { mutableStateOf(false) }
    /** Why there is no position to go to. */
    var message by remember { mutableStateOf<Int?>(null) }
    var wait by remember { mutableStateOf<RecenterWait?>(null) }

    fun recenter() {
        message = positionMissing(gps.locationOn, session.hasPosition())
        // To the last known position, if there is one; to the new one once it comes.
        map.recenter()
        frames.requestFrame()
        wait = if (session.hasPosition()) null else RecenterWait(taps.touches, RECENTER_LOOKS)
    }
    // Ends with this screen: a place or a category moves the camera itself.
    wait?.let { waiting ->
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(waiting, lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    val (on, found) = gps.locationOn to session.hasPosition()
                    val step = waiting.look(on, found, taps.touches)
                    // Once given up, nothing waits any more.
                    message = if (step == RecenterStep.WAIT) positionMissing(on, found) else null
                    if (step == RecenterStep.RECENTER) {
                        map.recenter()
                        frames.requestFrame()
                    }
                    if (step != RecenterStep.WAIT) break
                    delay(RECENTER_POLL_MS)
                }
                wait = null
            }
        }
    }
    var dragged by remember { mutableFloatStateOf(0f) }
    val openDrag = with(LocalDensity.current) { OPEN_DRAG.toPx() }
    val drag = rememberDraggableState { dy ->
        dragged += dy
        if (dragged < -openDrag) onSearch()
    }
    val ask = rememberLocationRequest(
        gps,
        onGranted = {
            onPermission()
            recenter()
        },
        onRefused = { approximate ->
            message = if (approximate) R.string.position_approximate else R.string.position_denied
        },
    )

    Box(Modifier.fillMaxSize()) {
        MapSheet(
            covered,
            info.attribution,
            Modifier.draggable(drag, Orientation.Vertical, onDragStarted = { dragged = 0f }),
            above = {
                if (error != null) {
                    ErrorBanner(error, onDismissError, Modifier.padding(horizontal = 15.dp).coversMap(covered))
                }
                RecenterButton(
                    colors,
                    onClick = { if (gps.permitted) recenter() else ask() },
                    Modifier.padding(end = 15.dp).size(63.dp).testTag("recenter").coversMap(covered),
                )
            },
        ) {
            GrabHandle()
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                SearchBar(onSearch, Modifier.weight(1f))
                RoutesButton(onRoutes)
            }
            message?.let {
                Text(
                    stringResource(it),
                    Modifier.padding(top = 9.dp),
                    color = mutedText(isSystemInDarkTheme()),
                    style = driveText(16.5.sp),
                )
            }
        }
        Box(Modifier.align(Alignment.TopEnd).windowInsetsPadding(mapInsets).padding(9.dp)) {
            frameStats(Modifier)
        }
        if (menu) {
            BackHandler { menu = false }
            // Behind the panel: a tap anywhere else closes it.
            Box(Modifier.fillMaxSize().pointerInput(Unit) { detectTapGestures { menu = false } })
        }
        Column(
            Modifier.windowInsetsPadding(mapInsets).padding(15.dp),
            verticalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            MenuButton({ menu = !menu }, Modifier.coversMap(covered))
            if (menu) {
                MenuPanel(
                    info,
                    onChangePack = {
                        menu = false
                        onChangePack()
                    },
                    simulated,
                    onSimulated,
                    Modifier.coversMap(covered),
                )
            }
        }
    }
}

/** Opens the search. One line, whatever the language. */
@Composable
private fun SearchBar(onClick: () -> Unit, modifier: Modifier) {
    val dark = isSystemInDarkTheme()
    val colors = driveColors(dark)
    Surface(
        onClick = onClick,
        modifier = modifier.testTag("search_pill"),
        shape = RoundedCornerShape(21.dp),
        color = colors.badge,
        contentColor = mutedText(dark),
    ) {
        Row(
            Modifier.heightIn(min = 60.dp).padding(horizontal = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            SearchGlyph(colors.accent)
            Text(
                stringResource(R.string.search_pill),
                style = driveText(19.5.sp),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** ↱: plans a trip between any two points. */
@Composable
private fun RoutesButton(onClick: () -> Unit) {
    val description = stringResource(R.string.route_plan)
    Surface(
        onClick = onClick,
        modifier = Modifier.size(60.dp).testTag("routes").semantics { contentDescription = description },
        shape = RoundedCornerShape(21.dp),
        color = NavViolet,
    ) {
        ManeuverIcon(TurnGlyph(TurnShape.NORMAL), Modifier.padding(14.dp))
    }
}

/** ✕ */
@Composable
internal fun CloseButton(onClick: () -> Unit, modifier: Modifier = Modifier) {
    val colors = driveColors(isSystemInDarkTheme())
    val close = stringResource(R.string.action_close)
    Surface(
        onClick,
        modifier.size(48.dp).semantics { contentDescription = close },
        shape = CircleShape,
        color = colors.badge,
    ) {
        Canvas(Modifier.padding(17.dp)) {
            val line = 2.5.dp.toPx()
            val (w, h) = size
            drawLine(colors.text, Offset.Zero, Offset(w, h), line, StrokeCap.Round)
            drawLine(colors.text, Offset(w, 0f), Offset(0f, h), line, StrokeCap.Round)
        }
    }
}

/** A magnifying glass. */
@Composable
internal fun SearchGlyph(color: Color) {
    Canvas(Modifier.size(22.dp)) {
        val line = 2.5.dp.toPx()
        val r = size.width * 0.34f
        val c = Offset(r + line / 2, r + line / 2)
        drawCircle(color, r, c, style = Stroke(line))
        val edge = c + Offset(r, r) * 0.7071f
        drawLine(color, edge, Offset(size.width - line, size.height - line), line, StrokeCap.Round)
    }
}

/** The bar at the top of a sheet. */
@Composable
internal fun ColumnScope.GrabHandle() {
    val color = if (isSystemInDarkTheme()) Color(0xFF3A404A) else Color(0xFFD5D8DD)
    Box(
        Modifier.align(Alignment.CenterHorizontally)
            .padding(bottom = 15.dp)
            .size(54.dp, 6.dp)
            .background(color, CircleShape),
    )
}

/**
 * A sheet at the bottom of the map, with [above] and the attribution over it. On a screen wider
 * than high it takes a column on the left, as the driving panels do, and what is above it goes to
 * the bottom right of the map.
 *
 * [onFree] gets the part of the map nothing covers, in map px, once it is known and again when
 * the screen turns; not when only the sheet's text changes, so that the map stays still then.
 * A new value of [refit], if not null, has it told again, as it is with what is shown by then.
 * [coveredTop] is the lower edge of what else covers the top of the map, px.
 */
@Composable
internal fun MapSheet(
    covered: CoveredAreas,
    attribution: String,
    modifier: Modifier = Modifier,
    onFree: (ScreenRect) -> Unit = {},
    refit: Any? = null,
    coveredTop: () -> Float = { 0f },
    above: @Composable ColumnScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = driveColors(isSystemInDarkTheme())
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    val insets = mapInsets
    val left = insets.getLeft(density, direction)
    val right = insets.getRight(density, direction)
    val top = insets.getTop(density)
    val bottom = insets.getBottom(density)
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth > maxHeight
        val column = with(density) { panelColumn(maxWidth - (left + right).toDp()) }
        // On a high screen the map stays in view above the sheet, whatever the font size, and so
        // does the attribution under what covers the top.
        val highest = if (wide) {
            maxHeight - with(density) { top.toDp() } - 9.dp
        } else {
            minOf(maxHeight * 0.6f, maxHeight - with(density) { coveredTop().toDp() } - LEAST_MAP)
        }
        /** The top edge of all that is at the bottom of a high screen. */
        var edge by remember(wide) { mutableStateOf<Float?>(null) }
        fun free(): ScreenRect? {
            val upper = maxOf(top.toFloat(), coveredTop())
            val end = (constraints.maxWidth - right).toFloat()
            return if (wide) {
                val start = left + with(density) { column.toPx() }
                ScreenRect(start, upper, end, (constraints.maxHeight - bottom).toFloat())
            } else {
                edge?.let { ScreenRect(left.toFloat(), upper, end, it) }
            }
        }
        val tell by rememberUpdatedState(onFree)
        val known = wide || edge != null
        LaunchedEffect(wide, known, refit) {
            if (!known) return@LaunchedEffect
            // What has just come is laid out in this frame, after this.
            if (refit != null) withFrameNanos {}
            free()?.let { tell(it) }
        }

        val status: @Composable () -> Unit = {
            Column(
                verticalArrangement = Arrangement.spacedBy(9.dp),
                horizontalAlignment = Alignment.End,
            ) {
                above()
                Attribution(attribution, Modifier.coversMap(covered))
            }
        }
        val sheet: @Composable (Modifier) -> Unit = { place ->
            Surface(
                modifier = place.then(modifier).coversMap(covered),
                shape = RoundedCornerShape(topStart = 30.dp, topEnd = 30.dp),
                color = colors.panel,
                contentColor = colors.text,
                shadowElevation = 4.dp,
            ) {
                Column(
                    Modifier.windowInsetsPadding(insets.only(WindowInsetsSides.Bottom))
                        .padding(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 18.dp),
                    content = content,
                )
            }
        }
        Box(Modifier.fillMaxSize().windowInsetsPadding(insets.only(WindowInsetsSides.Horizontal))) {
            if (wide) {
                sheet(Modifier.align(Alignment.BottomStart).width(column).heightIn(max = highest))
                Box(
                    Modifier.align(Alignment.BottomEnd)
                        .padding(start = column)
                        .windowInsetsPadding(insets.only(WindowInsetsSides.Bottom)),
                ) { status() }
            } else {
                Column(
                    Modifier.align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .onGloballyPositioned { edge = it.positionInParent().y },
                    horizontalAlignment = Alignment.End,
                ) {
                    status()
                    sheet(Modifier.fillMaxWidth().heightIn(max = highest))
                }
            }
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
