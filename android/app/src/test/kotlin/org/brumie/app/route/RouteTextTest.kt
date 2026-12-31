// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import androidx.compose.ui.graphics.Color
import org.brumie.app.place.Strings
import org.brumie.ffi.RouteCardInfo
import org.brumie.ffi.RouteKind
import org.junit.Assert.assertEquals
import org.junit.Test

class RouteTextTest {
    private fun assertNote(en: String, fr: String, kinds: List<RouteKind>, tolls: Boolean, savedL: Double) {
        val note = cardNote(RouteCardInfo(kinds, 1000.0, 60.0, tolls, savedL))
        assertEquals(en, note.joinToString(", ", transform = Strings.en::text))
        assertEquals(fr, note.joinToString(", ", transform = Strings.fr::text))
    }

    @Test fun cardNotes() {
        val both = listOf(RouteKind.FASTEST, RouteKind.ECO)
        assertNote("Fastest, Eco, tolls", "Rapide, Éco, péages", both, tolls = true, savedL = 0.0)
        assertNote("Fastest", "Rapide", listOf(RouteKind.FASTEST), tolls = false, savedL = 0.04)
        assertNote("Eco, 0.1 L saved", "Éco, 0,1 L de moins", listOf(RouteKind.ECO), false, savedL = 0.1)
        assertNote(
            "Shortest, Simplest, tolls, 0.2 L saved",
            "Court, Simple, péages, 0,2 L de moins",
            listOf(RouteKind.SHORTEST, RouteKind.SIMPLEST),
            tolls = true,
            savedL = 0.2,
        )
    }

    @Test fun everyKindHasItsOwnStyle() {
        val styles = RouteKind.entries.map { it.style() }
        assertEquals(4, styles.map { it.name }.toSet().size)
        assertEquals(4, styles.map { it.icon }.toSet().size)
    }

    /** As in `docs/design/README.md` and on the map. */
    @Test fun colorsAreTheDesignOnes() {
        val dark = Color(0xFF2B2F36)
        val expected = mapOf(
            RouteKind.FASTEST to (Color(0xFFE3B505) to dark),
            RouteKind.ECO to (Color(0xFF1FA463) to Color.White),
            RouteKind.SHORTEST to (Color(0xFF0FB5C9) to Color.White),
            RouteKind.SIMPLEST to (Color(0xFF8C97A6) to Color.White),
        )
        assertEquals(expected, RouteKind.entries.associateWith { it.style().let { s -> s.color to s.ink } })
    }
}
