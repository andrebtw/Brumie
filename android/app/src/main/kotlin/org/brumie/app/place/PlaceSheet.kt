// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.drive.resolve
import org.brumie.app.map.CoveredAreas
import org.brumie.app.nav.GoAction
import org.brumie.app.nav.formatDistance
import org.brumie.app.search.IconDisc
import org.brumie.app.ui.GrabHandle
import org.brumie.app.ui.MapSheet
import org.brumie.app.ui.NavViolet
import org.brumie.app.ui.Screen
import org.brumie.app.ui.mutedText
import org.brumie.ffi.PlaceIcon
import org.brumie.ffi.ScreenRect
import org.brumie.ffi.SearchHit

/**
 * What is known of [hit], Directions and Go, over the map. [onFree]: see [MapSheet].
 * [onDirections] null: Directions is disabled.
 */
@Composable
internal fun PlaceSheet(
    hit: SearchHit,
    go: GoAction,
    onDirections: (() -> Unit)?,
    covered: CoveredAreas,
    attribution: String,
    onFree: (ScreenRect) -> Unit,
) {
    val dark = isSystemInDarkTheme()
    val colors = driveColors(dark)
    val muted = mutedText(dark)
    MapSheet(covered, attribution, onFree = onFree) {
        GrabHandle()
        // Scrolls when a large font needs more room: the buttons always stay.
        Column(
            Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Text(
                hitTitle(hit).resolve(),
                Modifier.testTag("place_title"),
                style = driveText(24.sp, FontWeight.ExtraBold),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            // An unnamed place has its category as title.
            categoryName(hit.category)?.takeIf { hit.name.isNotEmpty() }?.let {
                Text(
                    stringResource(it),
                    color = hit.icon.style().color,
                    style = driveText(16.5.sp, FontWeight.SemiBold),
                )
            }
            hitAddress(hit)?.let {
                Text(
                    it,
                    color = muted,
                    style = driveText(16.5.sp),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                formatDistance(hit.distanceM, LocalConfiguration.current.locales[0]),
                color = muted,
                style = driveText(16.5.sp),
                maxLines = 1,
                softWrap = false,
            )
            (if (go.busy) R.string.search_planning else go.message)?.let {
                Text(stringResource(it), Modifier.padding(top = 6.dp), style = driveText(16.5.sp))
            }
        }
        Row(Modifier.padding(top = 18.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            SheetButton(
                stringResource(R.string.place_directions), colors.badge, colors.accent,
                enabled = onDirections != null, onClick = { onDirections?.invoke() },
                Modifier.weight(1f).testTag("directions"),
            )
            SheetButton(
                stringResource(R.string.search_go), NavViolet, Color.White,
                enabled = !go.busy, onClick = go.run,
                Modifier.weight(1f).testTag("go"),
            )
        }
    }
}

/** A long word gets smaller rather than cut: the two buttons stay as wide as each other. */
@Composable
private fun SheetButton(
    text: String,
    color: Color,
    ink: Color,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier,
) {
    Surface(onClick, modifier, enabled, RoundedCornerShape(18.dp), color, ink) {
        Box(
            Modifier.heightIn(min = 57.dp).padding(horizontal = 9.dp).alpha(if (enabled) 1f else 0.45f),
            Alignment.Center,
        ) {
            Text(
                text,
                style = driveText(19.5.sp, FontWeight.ExtraBold),
                maxLines = 1,
                autoSize = TextAutoSize.StepBased(minFontSize = 9.sp, maxFontSize = 19.5.sp),
            )
        }
    }
}

/** The category whose pins are on the map: its name, how many, and ✕. */
@Composable
internal fun CategoryBar(
    category: Screen.Category,
    onClose: () -> Unit,
    covered: CoveredAreas,
    attribution: String,
    onFree: (ScreenRect) -> Unit,
) {
    val dark = isSystemInDarkTheme()
    val colors = driveColors(dark)
    val close = stringResource(R.string.action_close)
    MapSheet(covered, attribution, Modifier.testTag("pins_bar"), onFree) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(15.dp),
        ) {
            IconDisc(category.hits.firstOrNull()?.icon ?: PlaceIcon.OTHER)
            Text(
                stringResource(categoryName(category.id) ?: R.string.hit_place),
                Modifier.weight(1f),
                style = driveText(19.5.sp, FontWeight.ExtraBold),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                category.hits.size.toString(),
                Modifier.testTag("pins_count"),
                color = mutedText(dark),
                style = driveText(19.5.sp),
                maxLines = 1,
                softWrap = false,
            )
            Surface(
                onClose,
                Modifier.size(48.dp).testTag("pins_close").semantics { contentDescription = close },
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
    }
}
