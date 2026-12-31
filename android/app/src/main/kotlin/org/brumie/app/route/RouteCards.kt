// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.drive.resolve
import org.brumie.app.nav.TextLine
import org.brumie.app.nav.formatArrival
import org.brumie.app.nav.formatDistance
import org.brumie.app.nav.formatDuration
import org.brumie.app.ui.mutedText
import org.brumie.ffi.RouteCardInfo

private const val MINUTE_MS = 60_000L

/** One card per route; a tap selects it. */
@Composable
internal fun RouteCards(cards: List<RouteCardInfo>, selected: Int, enabled: Boolean, onSelect: (Int) -> Unit) {
    val now = currentMinute()
    Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(3.dp)) {
        cards.forEachIndexed { i, card ->
            RouteCardRow(card, arrivalFrom = now.takeIf { i == selected }, enabled) { onSelect(i) }
        }
    }
}

/** The time, read again every minute while the app is on screen: arrival times move on. */
@Composable
private fun currentMinute(): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                now = System.currentTimeMillis()
                delay(MINUTE_MS - now % MINUTE_MS)
            }
        }
    }
    return now
}

/** Type icon, time and distance, then what sets the route apart. [arrivalFrom] null: not selected. */
@Composable
private fun RouteCardRow(card: RouteCardInfo, arrivalFrom: Long?, enabled: Boolean, onSelect: () -> Unit) {
    val dark = isSystemInDarkTheme()
    val locale = LocalConfiguration.current.locales[0]
    val is24h = DateFormat.is24HourFormat(LocalContext.current)
    val style = card.kinds.first().style()
    val note = cardNote(card) + listOfNotNull(
        arrivalFrom?.let {
            TextLine(R.string.route_arrive, listOf(formatArrival(it, card.durationS, is24h, locale)))
        },
    )
    Row(
        Modifier
            .fillMaxWidth()
            .testTag("route_card")
            .clip(RoundedCornerShape(18.dp))
            .background(if (arrivalFrom != null) driveColors(dark).badge else Color.Transparent)
            .selectable(arrivalFrom != null, enabled, role = Role.RadioButton, onClick = onSelect)
            .heightIn(min = 57.dp)
            .padding(horizontal = 9.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(13.5.dp),
    ) {
        Box(Modifier.size(39.dp).background(style.color, CircleShape), Alignment.Center) {
            Icon(painterResource(style.icon), null, Modifier.size(25.dp), tint = style.ink)
        }
        Column(Modifier.weight(1f)) {
            // The distance goes under the time when a large font leaves no room beside it.
            FlowRow(horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                Text(
                    formatDuration(card.durationS, locale),
                    Modifier.alignByBaseline(),
                    style = driveText(21.sp, FontWeight.ExtraBold),
                    maxLines = 1,
                    softWrap = false,
                )
                Text(
                    formatDistance(card.lengthM, locale),
                    Modifier.alignByBaseline(),
                    style = driveText(19.5.sp),
                    maxLines = 1,
                    softWrap = false,
                )
            }
            Text(
                note.map { it.resolve() }.joinToString(", "),
                color = mutedText(dark),
                style = driveText(16.5.sp),
            )
        }
    }
}
