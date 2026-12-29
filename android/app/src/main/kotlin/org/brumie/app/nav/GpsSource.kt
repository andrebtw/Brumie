// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Bundle
import android.os.HandlerThread
import org.brumie.ffi.GpsFix

/**
 * `GPS_PROVIDER` updates on a thread of their own, "brumie-gps", handed to [onFix]. The GPS
 * chip only: no network or Play Services location. A fix is never logged and never kept here.
 *
 * [start] and [stop] may be called from any thread. [onFix] runs on "brumie-gps" under this
 * source's lock, so it must be short and must not wait for the thread that calls them. In
 * return, no [onFix] call starts or is still running once [stop] has returned.
 */
class GpsSource(context: Context, private val onFix: (GpsFix) -> Unit) {
    private val context = context.applicationContext
    private val lock = Any()

    /** The running updates; null when stopped. Guarded by [lock]. */
    private var updates: Updates? = null

    /** The precise location permission is granted. An approximate one cannot guide a car. */
    val permitted: Boolean
        get() = context.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) ==
            PackageManager.PERMISSION_GRANTED

    /** Location is switched on in the settings. */
    val locationOn: Boolean
        get() = context.getSystemService(LocationManager::class.java)?.isLocationEnabled == true

    /**
     * Asks for a fix every [intervalMs], replacing another interval. Does nothing without the
     * permission or a GPS: call it again once the permission is granted. A GPS switched off in
     * the settings delivers as soon as it is switched on.
     */
    @SuppressLint("MissingPermission") // `permitted`, and SecurityException.
    fun start(intervalMs: Long) {
        synchronized(lock) {
            if (updates?.intervalMs == intervalMs) return
            stop()
            if (!permitted) return
            val manager = context.getSystemService(LocationManager::class.java) ?: return
            if (LocationManager.GPS_PROVIDER !in manager.allProviders) return
            val next = Updates(manager, intervalMs)
            try {
                manager.requestLocationUpdates(
                    LocationManager.GPS_PROVIDER, intervalMs, 0f, next, next.thread.looper,
                )
                updates = next
            } catch (_: SecurityException) {
                // Revoked since the check.
                next.thread.quit()
            }
        }
    }

    /** Ends the updates and their thread. Does nothing when stopped. */
    fun stop() {
        synchronized(lock) {
            val current = updates ?: return
            updates = null
            // Allowed even when the permission is gone.
            current.manager.removeUpdates(current)
            current.thread.quit()
        }
    }

    private inner class Updates(
        val manager: LocationManager,
        val intervalMs: Long,
    ) : LocationListener {
        val thread = HandlerThread("brumie-gps").apply { start() }

        override fun onLocationChanged(location: Location) {
            synchronized(lock) {
                // A fix already on its way when these updates ended is dropped.
                if (updates === this) onFix(location.toGpsFix())
            }
        }

        // Android 10 has no default for these three.
        override fun onProviderEnabled(provider: String) = Unit

        override fun onProviderDisabled(provider: String) = Unit

        @Deprecated("Deprecated in Java")
        override fun onStatusChanged(provider: String?, status: Int, extras: Bundle?) = Unit
    }
}

private fun Location.toGpsFix() = GpsFix(
    lon = longitude,
    lat = latitude,
    speedMps = if (hasSpeed()) speed else null,
    bearingDeg = if (hasBearing()) bearing else null,
    accuracyM = if (hasAccuracy()) accuracy else null,
)
