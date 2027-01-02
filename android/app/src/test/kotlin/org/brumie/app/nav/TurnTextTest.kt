// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import java.io.File
import org.brumie.app.R
import org.brumie.ffi.TurnInfo
import org.brumie.ffi.TurnKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TurnTextTest {
    private fun turn(
        kind: TurnKind,
        street: String = "",
        roadRef: String = "",
        toward: String = "",
        exit: Int = 0,
    ) = TurnInfo(kind, street, roadRef, toward, exit.toUByte(), null, emptyList())

    private fun roundabout(exit: Int) = turnAction(turn(TurnKind.ROUNDABOUT, exit = exit))

    @Test fun everyTurnKindHasAnAction() {
        val others = TurnKind.entries - TurnKind.ROUNDABOUT
        val ids = others.map { turnAction(turn(it)).id }
        ids.forEach { assertNotEquals(0, it) }
        assertEquals("one action per kind", others.size, ids.toSet().size)

        assertEquals(TextLine(R.string.turn_roundabout, listOf(TextLine(R.string.exit_2))), roundabout(2))
    }

    @Test fun roundaboutExitsUseTheirOrdinal() {
        fun exit(n: Int) = roundabout(n).args.single() as TextLine
        assertEquals(TextLine(R.string.exit_1), exit(1))
        assertEquals(TextLine(R.string.exit_9), exit(9))
        assertEquals(9, (1..9).map { exit(it).id }.toSet().size)
        assertEquals(TextLine(R.string.exit_n, listOf(10)), exit(10))
        // No exit counted: never "the 0th exit".
        assertEquals(TextLine(R.string.turn_roundabout_no_exit), roundabout(0))
    }

    @Test fun nestedLinesResolveBeforeTheirParent() {
        val strings = mapOf(R.string.turn_roundabout to "Take the %1\$s exit", R.string.exit_2 to "2nd")
        val text = roundabout(2).text { id, args -> strings.getValue(id).format(*args) }
        assertEquals("Take the 2nd exit", text)
    }

    @Test fun roadFallsBackToRefThenToward() {
        fun road(street: String, ref: String, toward: String) =
            turnRoad(turn(TurnKind.LEFT, street, ref, toward))

        assertEquals(TextLine(R.string.road_name, listOf("Rue Blatin")), road("Rue Blatin", "D 68", "Riom"))
        assertEquals(TextLine(R.string.road_name, listOf("A 71")), road("", "A 71", "Riom"))
        assertEquals(TextLine(R.string.road_toward, listOf("Riom")), road("", "", "Riom"))
        assertNull(road("", "", ""))
    }

    @Test fun noMiddleDotInAnyString() {
        // Unit tests run from the module directory.
        for (path in listOf("src/main/res/values/strings.xml", "src/main/res/values-fr/strings.xml")) {
            assertFalse("\"·\" in $path", File(path).readText().contains('·'))
        }
    }

    @Test fun noMiddleDotEscapedEither() {
        val escaped = listOf("\\u00B7", "&#183;", "&#xB7;")
        for (path in listOf("src/main/res/values/strings.xml", "src/main/res/values-fr/strings.xml")) {
            val text = File(path).readText()
            for (dot in escaped) assertFalse("$dot in $path", text.contains(dot, ignoreCase = true))
        }
    }
}
