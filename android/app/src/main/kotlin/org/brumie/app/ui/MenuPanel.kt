// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.brumie.app.BuildConfig
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.ffi.PackInfo

@Composable
internal fun MenuButton(onClick: () -> Unit, modifier: Modifier = Modifier) {
    val colors = driveColors(isSystemInDarkTheme())
    val description = stringResource(R.string.menu_open)
    Surface(
        onClick = onClick,
        modifier = modifier.size(57.dp).testTag("menu").semantics { contentDescription = description },
        shape = CircleShape,
        color = colors.panel,
        shadowElevation = 4.dp,
    ) {
        Canvas(Modifier.padding(18.dp)) {
            val line = 2.5.dp.toPx()
            for (y in listOf(0.15f, 0.5f, 0.85f)) {
                drawLine(
                    colors.accent,
                    Offset(line / 2, size.height * y),
                    Offset(size.width - line / 2, size.height * y),
                    line,
                    StrokeCap.Round,
                )
            }
        }
    }
}

/** The map pack and, in debug builds, the simulated drive. Scrolls on a low screen. */
@Composable
internal fun MenuPanel(
    info: PackInfo,
    onChangePack: () -> Unit,
    simulated: Boolean,
    onSimulated: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = driveColors(isSystemInDarkTheme())
    Surface(
        modifier = modifier.widthIn(max = 400.dp),
        shape = RoundedCornerShape(21.dp),
        color = colors.panel,
        contentColor = colors.text,
        shadowElevation = 4.dp,
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            Text(stringResource(R.string.menu_pack), style = driveText(19.5.sp, FontWeight.ExtraBold))
            PackStatusChip(info)
            TextButton(onClick = onChangePack) {
                Text(
                    stringResource(R.string.pack_change),
                    color = colors.accent,
                    style = driveText(16.5.sp, FontWeight.SemiBold),
                )
            }
            if (BuildConfig.DEBUG) SimSwitch(simulated, onSimulated)
        }
    }
}

/** Debug builds: Go and Start begin a simulated drive where the plain map was left. */
@Composable
private fun SimSwitch(on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.testTag("sim_switch")
            .toggleable(on, role = Role.Switch, onValueChange = onChange)
            .heightIn(min = 48.dp)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(R.string.sim_switch), style = driveText(16.5.sp))
        Switch(on, onCheckedChange = null, colors = SwitchDefaults.colors(checkedTrackColor = NavViolet))
    }
}
