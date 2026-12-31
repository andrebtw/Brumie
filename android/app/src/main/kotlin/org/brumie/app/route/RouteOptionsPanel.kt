// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import androidx.annotation.StringRes
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.ui.CloseButton
import org.brumie.app.ui.NavViolet
import org.brumie.app.ui.mutedText
import org.brumie.ffi.TripOptions

/** What ⚙ opens, in the sheet in place of the cards: options of every route. */
@Composable
internal fun RouteOptionsPanel(options: TripOptions, onOptions: (TripOptions) -> Unit, onClose: () -> Unit) {
    val dark = isSystemInDarkTheme()
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            stringResource(R.string.route_options),
            Modifier.weight(1f),
            style = driveText(24.sp, FontWeight.ExtraBold),
        )
        CloseButton(onClose, Modifier.testTag("route_options_close"))
    }
    Column(Modifier.verticalScroll(rememberScrollState())) {
        Row(
            Modifier
                .fillMaxWidth()
                .testTag("avoid_highways")
                .toggleable(
                    !options.highwaysAllowed,
                    role = Role.Switch,
                    onValueChange = { onOptions(options.copy(highwaysAllowed = !it)) },
                )
                .heightIn(min = 60.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(stringResource(R.string.route_avoid_highways), Modifier.weight(1f), style = driveText(19.5.sp))
            Switch(
                !options.highwaysAllowed,
                onCheckedChange = null,
                colors = SwitchDefaults.colors(checkedTrackColor = NavViolet),
            )
        }
        HorizontalDivider(color = driveColors(dark).badge)
        LaterRow(R.string.route_avoid_dirt)
        HorizontalDivider(color = driveColors(dark).badge)
        LaterRow(R.string.route_top_speed)
        HorizontalDivider(color = driveColors(dark).badge)
        Text(
            stringResource(R.string.route_options_note),
            Modifier.padding(top = 15.dp),
            color = mutedText(dark),
            style = driveText(16.5.sp),
        )
    }
}

/** An option this version does not have yet. */
@Composable
private fun LaterRow(@StringRes name: Int) {
    val grey = mutedText(isSystemInDarkTheme())
    Row(
        Modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) { disabled() }
            .heightIn(min = 60.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(name), Modifier.weight(1f), color = grey, style = driveText(19.5.sp))
        Text(stringResource(R.string.route_later), color = grey, style = driveText(16.5.sp))
    }
}
