// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.nav.GpsSource
import org.brumie.app.nav.NavSession
import org.brumie.app.nav.formatDistance
import org.brumie.app.nav.goBlocker
import org.brumie.app.ui.NavViolet
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.SearchHit

// Search and place sheet of the first drive: just enough to Go somewhere.

/** One search, from opening it to leaving it. In memory only, never saved or logged. */
internal class SearchState(
    /** The map's center when the search was opened: the reference without a position. */
    val center: GeoPoint,
) {
    var query by mutableStateOf("")
    var hits by mutableStateOf(emptyList<SearchHit>())
}

private fun address(hit: SearchHit): String = "${hit.house} ${hit.street}".trim()

/** The name, else the address, else the town. */
internal fun titleLine(hit: SearchHit): String =
    hit.name.ifEmpty { address(hit) }.ifEmpty { hit.town }

/** What [titleLine] leaves out: the address of a named place, the postcode and the town. */
internal fun contextLine(hit: SearchHit): String {
    val address = if (hit.name.isEmpty()) "" else address(hit)
    return listOf(address, "${hit.detail} ${hit.town}".trim()).filter { it.isNotEmpty() }.joinToString(", ")
}

/** Opens the search. One line, whatever the language. */
@Composable
internal fun SearchPill(onClick: () -> Unit, modifier: Modifier = Modifier) {
    val colors = driveColors(isSystemInDarkTheme())
    val accent = colors.accent
    Surface(
        onClick = onClick,
        modifier = modifier.fillMaxWidth().testTag("search_pill"),
        shape = CircleShape,
        color = colors.panel,
        contentColor = colors.text,
        shadowElevation = 4.dp,
    ) {
        Row(
            Modifier.heightIn(min = 56.dp).padding(horizontal = 20.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Canvas(Modifier.size(22.dp)) {
                val line = 2.5.dp.toPx()
                val r = size.width * 0.34f
                val c = Offset(r + line / 2, r + line / 2)
                drawCircle(accent, r, c, style = Stroke(line))
                val edge = c + Offset(r, r) * 0.7071f
                drawLine(accent, edge, Offset(size.width - line, size.height - line), line, StrokeCap.Round)
            }
            Text(
                stringResource(R.string.search_pill),
                style = MaterialTheme.typography.titleMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** The search field and its results, over the whole map. */
@Composable
internal fun SearchScreen(search: SearchState, session: NavSession, onPick: (SearchHit) -> Unit) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    LaunchedEffect(search, session) {
        snapshotFlow { search.query }.collectLatest { search.hits = session.search(it, search.center).hits }
    }
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(Modifier.safeDrawingPadding()) {
            PrivateTextInput {
                TextField(
                    value = search.query,
                    onValueChange = { search.query = it },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(12.dp)
                        .focusRequester(focus)
                        .testTag("search_field")
                        .noAutofill(),
                    placeholder = { Text(stringResource(R.string.search_hint), maxLines = 1) },
                    singleLine = true,
                )
            }
            LazyColumn(Modifier.fillMaxSize()) {
                items(search.hits) { HitRow(it, onClick = { onPick(it) }) }
            }
        }
    }
}

@Composable
private fun HitRow(hit: SearchHit, onClick: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .testTag("search_row")
            .clickable(onClick = onClick)
            .heightIn(min = 56.dp)
            .padding(horizontal = 20.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                titleLine(hit),
                style = MaterialTheme.typography.bodyLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            val context = contextLine(hit)
            if (context.isNotEmpty()) {
                Text(
                    context,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        DistanceText(hit)
    }
}

@Composable
private fun DistanceText(hit: SearchHit) {
    Text(
        formatDistance(hit.distanceM, LocalConfiguration.current.locales[0]),
        style = MaterialTheme.typography.bodyMedium,
        maxLines = 1,
        softWrap = false,
    )
}

/**
 * The place and its Go button. [simulateFrom] gives the start of a simulated drive (debug
 * builds), or null for a real one, which needs the location permission and a position.
 * [onPermission] when the permission was just granted, [onStarted] once the trip runs.
 */
@Composable
internal fun PlaceSheet(
    hit: SearchHit,
    session: NavSession,
    gps: GpsSource,
    simulateFrom: () -> GeoPoint?,
    onPermission: () -> Unit,
    onStarted: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = driveColors(isSystemInDarkTheme())
    // Leaving the sheet cancels this: a route still being computed then starts nothing.
    val scope = rememberCoroutineScope()
    var planning by remember(hit) { mutableStateOf(false) }
    var message by remember(hit) { mutableStateOf<Int?>(null) }

    fun plan(from: GeoPoint?) {
        planning = true
        message = null
        scope.launch {
            val reason = session.go(from, hit.place, simulated = from != null)
            planning = false
            message = reason
            if (reason == null) onStarted()
        }
    }

    fun drive() {
        val blocker = goBlocker(gps.locationOn, session.hasPosition())
        if (blocker == null) plan(null) else message = blocker
    }

    val ask = rememberLauncherForActivityResult(RequestMultiplePermissions()) { granted ->
        if (gps.permitted) {
            onPermission()
            drive()
        } else {
            // Android lets the user give an approximate position only.
            val approximate = granted[Manifest.permission.ACCESS_COARSE_LOCATION] == true
            message = if (approximate) R.string.gps_approximate else R.string.gps_denied
        }
    }

    // Says what is still missing, until Go works: location may be switched on meanwhile.
    if (message == R.string.drive_waiting || message == R.string.gps_off) {
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(session, gps, lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    message = goBlocker(gps.locationOn, session.hasPosition()) ?: break
                    delay(500)
                }
                message = null
            }
        }
    }

    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(topStart = 27.dp, topEnd = 27.dp),
        color = colors.panel,
        contentColor = colors.text,
        shadowElevation = 4.dp,
    ) {
        Column(
            Modifier
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal),
                )
                .padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                titleLine(hit),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.ExtraBold,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            val context = contextLine(hit)
            if (context.isNotEmpty()) {
                Text(context, style = MaterialTheme.typography.bodyMedium)
            }
            DistanceText(hit)
            (if (planning) R.string.search_planning else message)?.let {
                Text(stringResource(it), style = MaterialTheme.typography.bodyLarge)
            }
            Button(
                onClick = {
                    val from = simulateFrom()
                    when {
                        from != null -> plan(from)
                        gps.permitted -> drive()
                        else -> ask.launch(
                            arrayOf(
                                Manifest.permission.ACCESS_FINE_LOCATION,
                                Manifest.permission.ACCESS_COARSE_LOCATION,
                            ),
                        )
                    }
                },
                modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp).testTag("go"),
                enabled = !planning,
                colors = ButtonDefaults.buttonColors(containerColor = NavViolet, contentColor = Color.White),
            ) {
                Text(
                    stringResource(R.string.search_go),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.ExtraBold,
                    maxLines = 1,
                )
            }
        }
    }
}
