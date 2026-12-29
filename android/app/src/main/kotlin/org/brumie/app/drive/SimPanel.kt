// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.brumie.app.BuildConfig
import org.brumie.app.R
import org.brumie.app.nav.NavSession
import org.brumie.ffi.SimGps
import org.brumie.ffi.TripSnapshot

/**
 * Debug builds, simulated trips only: the simulated car's controls. Their content descriptions
 * are fixed names, so that adb scripts find them in any language.
 */
@Composable
internal fun SimPanel(
    trip: TripSnapshot,
    session: NavSession,
    colors: DriveColors,
    modifier: Modifier = Modifier,
) {
    val sim = trip.sim
    if (!BuildConfig.DEBUG || sim == null) return
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        SimButton(stringResource(R.string.sim_speed, sim.timeSpeed.toInt()), "sim_speed", colors) {
            session.simSetTimeSpeed(nextTimeSpeed(sim.timeSpeed))
        }
        SimButton(stringResource(gpsLabel(sim.gps)), "sim_gps", colors) { session.simCycleGps() }
        SimButton(stringResource(R.string.sim_wrong_turn), "sim_wrong_turn", colors) {
            session.simWrongTurn()
        }
        trip.lastRerouteMs?.let {
            Surface(shape = RoundedCornerShape(12.dp), color = colors.panel, contentColor = colors.text) {
                Text(
                    stringResource(R.string.sim_last_reroute, it.toInt()),
                    Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                    style = driveText(13.sp),
                )
            }
        }
    }
}

private fun gpsLabel(gps: SimGps): Int = when (gps) {
    SimGps.CLEAN -> R.string.sim_gps_clean
    SimGps.NORMAL -> R.string.sim_gps_normal
    SimGps.POOR -> R.string.sim_gps_poor
    SimGps.TUNNEL -> R.string.sim_gps_tunnel
}

@Composable
private fun SimButton(text: String, name: String, colors: DriveColors, onClick: () -> Unit) {
    Surface(
        onClick = onClick,
        modifier = Modifier.semantics { contentDescription = name },
        shape = RoundedCornerShape(12.dp),
        color = colors.panel,
        contentColor = colors.text,
    ) {
        Box(Modifier.heightIn(min = 48.dp).padding(horizontal = 12.dp), Alignment.CenterStart) {
            Text(text, style = driveText(15.sp), maxLines = 1)
        }
    }
}
