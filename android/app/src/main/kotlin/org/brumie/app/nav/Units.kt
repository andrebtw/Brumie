// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.roundToLong

// Distances and times as the driving screen writes them. The unit symbols are the same in
// every language of the app; only the number format follows the locale.

/**
 * [m] metres: to the nearest 5 m under 100 m, 10 m under 1 km, then in km with one decimal
 * under 10 km and none above. A value that rounds up to the next range is written its way.
 */
fun formatDistance(m: Double, locale: Locale): String {
    val step = if (m < 100) 5 else 10
    val metres = (m / step).roundToLong() * step
    if (metres < 1000) return "$metres m"
    val tenths = (m / 100).roundToLong()
    if (tenths < 100) return String.format(locale, "%.1f km", tenths / 10.0)
    return String.format(locale, "%d km", (m / 1000).roundToLong())
}

/** [s] seconds as "< 1 min", "23 min" or "1 h 05", to the nearest minute. */
fun formatDuration(s: Double, locale: Locale): String {
    if (s < 60) return "< 1 min"
    val minutes = (s / 60).roundToLong()
    if (minutes < 60) return String.format(locale, "%d min", minutes)
    return String.format(locale, "%d h %02d", minutes / 60, minutes % 60)
}

/** The wall clock time [remainingS] seconds after [nowMillis], in the device's zone. */
fun formatArrival(nowMillis: Long, remainingS: Double, is24h: Boolean, locale: Locale): String {
    val arrival = Instant.ofEpochMilli(nowMillis + (remainingS * 1000).roundToLong())
    return DateTimeFormatter.ofPattern(if (is24h) "HH:mm" else "h:mm a", locale)
        .format(arrival.atZone(ZoneId.systemDefault()))
}
