// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.brumie.app.R
import org.brumie.ffi.GeoPoint

/** How often a trip that waits for location or a fix looks again. */
private const val WAIT_POLL_MS = 500L

/** A button that starts a trip. */
internal class GoAction(
    /** The trip is on its way: another [run] would only replace it. */
    val busy: Boolean,
    /** What the trip waits for, or why it did not start; null: nothing to say. */
    @param:StringRes val message: Int?,
    val run: () -> Unit,
)

/**
 * What stands between a tap and a trip: the location permission, location switched on, a
 * position. [start] then starts the trip and answers null once it runs, else the reason it does
 * not; its argument is null for a real trip, or where a simulated one starts, from
 * [simulateFrom] (debug builds), which needs none of the three. Leaving the screen cancels it.
 *
 * [onPermission] when the permission was just granted, [onStarted] once the trip runs.
 */
@Composable
internal fun rememberGoAction(
    session: NavSession,
    gps: GpsSource,
    simulateFrom: () -> GeoPoint?,
    onPermission: () -> Unit,
    onStarted: () -> Unit,
    start: suspend (from: GeoPoint?) -> Int?,
): GoAction {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf<Int?>(null) }

    fun launch(from: GeoPoint?) {
        busy = true
        message = null
        scope.launch {
            val reason = start(from)
            busy = false
            message = reason
            if (reason == null) onStarted()
        }
    }

    fun drive() {
        val blocker = goBlocker(gps.locationOn, session.hasPosition())
        if (blocker == null) launch(null) else message = blocker
    }

    val ask = rememberLocationRequest(
        gps,
        onGranted = {
            onPermission()
            drive()
        },
        onRefused = { approximate ->
            message = if (approximate) R.string.gps_approximate else R.string.gps_denied
        },
    )

    // Says what is still missing, until Go works: location may be switched on meanwhile.
    if (message == R.string.drive_waiting || message == R.string.gps_off) {
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(session, gps, lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    message = goBlocker(gps.locationOn, session.hasPosition()) ?: break
                    delay(WAIT_POLL_MS)
                }
                message = null
            }
        }
    }

    return GoAction(busy, message) {
        val from = simulateFrom()
        when {
            from != null -> launch(from)
            gps.permitted -> drive()
            else -> ask()
        }
    }
}

/**
 * Asks the user for the precise location. Android lets them give an approximate one only, which
 * is a refusal too.
 */
@Composable
internal fun rememberLocationRequest(
    gps: GpsSource,
    onGranted: () -> Unit,
    onRefused: (approximate: Boolean) -> Unit,
): () -> Unit {
    val launcher = rememberLauncherForActivityResult(RequestMultiplePermissions()) { granted ->
        if (gps.permitted) {
            onGranted()
        } else {
            onRefused(granted[Manifest.permission.ACCESS_COARSE_LOCATION] == true)
        }
    }
    return {
        launcher.launch(
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION),
        )
    }
}
