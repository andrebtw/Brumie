// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import android.text.format.DateFormat
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.border
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.Locale
import org.brumie.app.R
import org.brumie.app.nav.formatArrival
import org.brumie.app.nav.formatDistance
import org.brumie.app.nav.formatDuration
import org.brumie.ffi.TripSnapshot

/**
 * Arrival time, what is left, End, and what the app does not do with the trip: that last part
 * is left out when [compact], on a low screen.
 */
@Composable
internal fun TripPanel(
    trip: TripSnapshot,
    colors: DriveColors,
    locale: Locale,
    onEnd: () -> Unit,
    modifier: Modifier = Modifier,
    compact: Boolean = false,
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(topStart = 27.dp, topEnd = 27.dp),
        color = colors.panel,
        contentColor = colors.text,
    ) {
        Column(
            Modifier
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom))
                .padding(horizontal = 21.dp, vertical = if (compact) 9.dp else 15.dp),
            verticalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f)) { if (showsFigures(trip.status)) Figures(trip, locale) }
                Surface(
                    onClick = onEnd,
                    modifier = Modifier.testTag("end"),
                    shape = RoundedCornerShape(18.dp),
                    color = StopRed,
                    contentColor = Color.White,
                ) {
                    Text(
                        stringResource(R.string.drive_end),
                        Modifier.padding(horizontal = 18.dp, vertical = 12.dp),
                        style = driveText(19.5.sp, FontWeight.ExtraBold),
                        maxLines = 1,
                    )
                }
            }
            if (!compact) FlowRow(
                horizontalArrangement = Arrangement.spacedBy(9.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Badge(stringResource(R.string.drive_offline), colors)
                Badge(stringResource(R.string.drive_not_recorded), colors)
            }
        }
    }
}

@Composable
private fun Figures(trip: TripSnapshot, locale: Locale) {
    val is24h = DateFormat.is24HourFormat(LocalContext.current)
    Text(
        formatArrival(System.currentTimeMillis(), trip.remainingS, is24h, locale),
        style = driveText(30.sp, FontWeight.ExtraBold),
        maxLines = 1,
    )
    Text(
        stringResource(
            R.string.drive_left,
            formatDuration(trip.remainingS, locale),
            formatDistance(trip.remainingM, locale),
        ),
        style = driveText(19.5.sp),
    )
}

@Composable
private fun Badge(text: String, colors: DriveColors) {
    Text(
        text,
        Modifier
            .background(colors.badge, RoundedCornerShape(12.dp))
            .padding(horizontal = 10.5.dp, vertical = 4.5.dp),
        style = driveText(15.sp),
    )
}

/** The speed the GPS measures. */
@Composable
internal fun SpeedDisc(kmh: UShort?, colors: DriveColors, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier.size(69.dp).semantics(mergeDescendants = true) {},
        shape = CircleShape,
        color = colors.panel,
        contentColor = colors.text,
    ) {
        FixedTextSize {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Text(speedText(kmh), style = driveText(24.sp, FontWeight.ExtraBold), maxLines = 1)
                Text(stringResource(R.string.speed_unit), style = driveText(12.sp), maxLines = 1)
            }
        }
    }
}

/** The speed limit, as on the road sign. */
@Composable
internal fun LimitDisc(kmh: UShort, modifier: Modifier = Modifier) {
    val description = stringResource(R.string.speed_limit, kmh.toInt())
    Box(
        modifier
            .size(51.dp)
            .background(Color.White, CircleShape)
            .border(6.dp, StopRed, CircleShape)
            .clearAndSetSemantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        FixedTextSize {
            Text(
                kmh.toString(),
                style = driveText(19.5.sp, FontWeight.ExtraBold),
                color = Color(0xFF111418),
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

/** Shown after panning away: follows the car again. */
@Composable
internal fun RecenterButton(colors: DriveColors, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val description = stringResource(R.string.drive_recenter)
    Surface(
        onClick = onClick,
        modifier = modifier.size(60.dp).semantics { contentDescription = description },
        shape = CircleShape,
        color = colors.panel,
    ) {
        Canvas(Modifier.padding(16.dp)) {
            val c = center
            val r = size.minDimension * 0.32f
            val edge = size.minDimension / 2
            val line = 2.5.dp.toPx()
            drawCircle(colors.accent, r, c, style = Stroke(line))
            drawCircle(colors.accent, r * 0.35f, c)
            for (d in listOf(Offset(1f, 0f), Offset(-1f, 0f), Offset(0f, 1f), Offset(0f, -1f))) {
                drawLine(colors.accent, c + d * r, c + d * edge, line)
            }
        }
    }
}
