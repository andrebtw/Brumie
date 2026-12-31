// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.Locale
import org.brumie.app.R
import org.brumie.app.nav.formatDistance
import org.brumie.app.nav.turnAction
import org.brumie.app.ui.NavViolet
import org.brumie.ffi.LaneInfo
import org.brumie.ffi.TurnInfo

/**
 * The next turn, or why there is none. Violet by day and by night. [compact] on a low screen:
 * less padding, and one line for the road when there are lanes to show.
 */
@Composable
internal fun TurnCard(
    content: CardContent,
    locale: Locale,
    modifier: Modifier = Modifier,
    compact: Boolean = false,
) {
    Surface(
        // One element for a screen reader.
        modifier = modifier.fillMaxWidth().testTag("turn_card").semantics(mergeDescendants = true) {},
        shape = RoundedCornerShape(24.dp),
        color = NavViolet,
        contentColor = Color.White,
    ) {
        Column(Modifier.padding(horizontal = 18.dp, vertical = if (compact) 9.dp else 15.dp)) {
            when (content) {
                is CardContent.Message -> CardText(stringResource(content.text))
                is CardContent.Turn -> TurnContent(content, locale, compact)
            }
        }
    }
}

@Composable
private fun TurnContent(content: CardContent.Turn, locale: Locale, compact: Boolean) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ManeuverIcon(
            glyph(content.turn.kind),
            Modifier.size(39.dp),
            description = turnAction(content.turn).resolve(),
        )
        Text(
            formatDistance(content.distanceM, locale),
            style = driveText(36.sp, FontWeight.ExtraBold),
            maxLines = 1,
            softWrap = false,
        )
    }
    val lines = if (compact && content.turn.lanes.isNotEmpty()) 1 else 2
    content.lines.forEach { CardText(it.resolve(), lines) }
    if (content.turn.lanes.isNotEmpty()) Lanes(content.turn.lanes)
}

@Composable
private fun CardText(text: String, maxLines: Int = 2) {
    Text(text, style = driveText(20.sp), maxLines = maxLines, overflow = TextOverflow.Ellipsis)
}

/** The lanes before the turn, narrower when there are too many for the card. */
@Composable
private fun Lanes(lanes: List<LaneInfo>) {
    Row(Modifier.padding(top = 9.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for (lane in lanes) {
            Canvas(
                Modifier
                    .weight(1f, fill = false)
                    .width(33.dp)
                    .height(30.dp)
                    .background(
                        if (lane.active) Color.White else Color.White.copy(alpha = 0.25f),
                        RoundedCornerShape(7.5.dp),
                    )
                    .padding(4.dp),
            ) {
                val color = if (lane.active) NavViolet else Color.White
                laneGlyphs(lane.directions).forEach { drawGlyph(it, color, 2.5.dp.toPx()) }
            }
        }
    }
}

/** What went wrong, for a short time; a screen reader says it when it shows. */
@Composable
internal fun TripNotice(text: String, colors: DriveColors, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier.testTag("trip_notice").semantics(mergeDescendants = true) {
            liveRegion = LiveRegionMode.Polite
        },
        shape = RoundedCornerShape(15.dp),
        color = colors.panel,
        contentColor = colors.text,
    ) {
        Text(
            text,
            Modifier.padding(horizontal = 13.5.dp, vertical = 9.dp),
            style = driveText(16.5.sp),
        )
    }
}

/** The turn after the one on the card. */
@Composable
internal fun ThenChip(turn: TurnInfo, distanceM: Double, locale: Locale, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier.semantics(mergeDescendants = true) {},
        shape = RoundedCornerShape(15.dp),
        color = Color(0xFF5B21B6),
        contentColor = Color.White,
    ) {
        Row(
            Modifier.padding(horizontal = 13.5.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(stringResource(R.string.drive_then), style = driveText(16.5.sp), maxLines = 1)
            ManeuverIcon(
                glyph(turn.kind),
                Modifier.size(21.dp),
                description = turnAction(turn).resolve(),
                stroke = 2.dp,
            )
            Text(
                formatDistance(distanceM, locale),
                style = driveText(16.5.sp),
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}
