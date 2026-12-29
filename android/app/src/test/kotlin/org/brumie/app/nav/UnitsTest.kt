// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import java.time.ZoneOffset
import java.time.ZonedDateTime
import java.util.Locale
import java.util.TimeZone
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test

class UnitsTest {
    private val zone = TimeZone.getDefault()

    @Before fun setUp() = TimeZone.setDefault(TimeZone.getTimeZone("GMT+01:00"))

    @After fun tearDown() = TimeZone.setDefault(zone)

    @Test fun distancesRoundLikeTheMockup() {
        assertEquals("300 m", formatDistance(300.0, Locale.FRANCE))
        assertEquals("1,2 km", formatDistance(1234.0, Locale.FRANCE))
        assertEquals("1.2 km", formatDistance(1234.0, Locale.US))
        assertEquals("31 km", formatDistance(31_400.0, Locale.FRANCE))
        assertEquals("45 m", formatDistance(47.0, Locale.FRANCE))
        assertEquals("340 m", formatDistance(336.0, Locale.FRANCE))
    }

    /** A value that rounds up to the next range is written the next range's way. */
    @Test fun distancesAtTheEdgesOfARange() {
        assertEquals("0 m", formatDistance(0.0, Locale.US))
        assertEquals("100 m", formatDistance(99.0, Locale.US))
        assertEquals("990 m", formatDistance(994.0, Locale.US))
        assertEquals("1.0 km", formatDistance(996.0, Locale.US))
        assertEquals("9.9 km", formatDistance(9940.0, Locale.US))
        assertEquals("10 km", formatDistance(9960.0, Locale.US))
    }

    @Test fun durations() {
        assertEquals("< 1 min", formatDuration(30.0, Locale.FRANCE))
        assertEquals("1 min", formatDuration(60.0, Locale.FRANCE))
        assertEquals("23 min", formatDuration(1380.0, Locale.FRANCE))
        assertEquals("1 h 00", formatDuration(3599.0, Locale.FRANCE))
        assertEquals("1 h 05", formatDuration(3900.0, Locale.FRANCE))
    }

    @Test fun arrivalClock24hAnd12h() {
        // 13:00 in the default zone, 23 min to go.
        val now = ZonedDateTime.of(2026, 12, 29, 13, 0, 0, 0, ZoneOffset.ofHours(1))
            .toInstant().toEpochMilli()
        assertEquals("13:23", formatArrival(now, 1380.0, true, Locale.FRANCE))
        assertEquals("1:23 PM", formatArrival(now, 1380.0, false, Locale.US))
        // Past midnight.
        assertEquals("00:30", formatArrival(now, 11.5 * 3600, true, Locale.FRANCE))
    }
}
