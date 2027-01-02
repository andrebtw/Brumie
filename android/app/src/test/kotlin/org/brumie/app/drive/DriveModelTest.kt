// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.ui.unit.dp
import org.brumie.app.R
import org.brumie.app.nav.TextLine
import org.brumie.app.nav.turnAction
import org.brumie.ffi.LaneInfo
import org.brumie.ffi.TripSnapshot
import org.brumie.ffi.TripStatus
import org.brumie.ffi.TurnInfo
import org.brumie.ffi.TurnKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DriveModelTest {
    private fun turn(
        kind: TurnKind,
        street: String = "",
        exit: Int = 0,
        lanes: List<LaneInfo> = emptyList(),
    ) = TurnInfo(kind, street, "", "", exit.toUByte(), null, lanes)

    private val left = turn(TurnKind.LEFT, "Rue Blatin")
    private val arrive = turn(TurnKind.ARRIVE)

    private fun snapshot(status: TripStatus, turn: TurnInfo? = left, then: TurnInfo? = arrive) =
        TripSnapshot(
            status = status,
            turn = turn,
            distanceToTurnM = 300.0,
            thenTurn = then,
            thenDistanceM = 1200.0,
            speedKmh = null,
            speedLimitKmh = null,
            remainingM = 31_000.0,
            remainingS = 1380.0,
            tollsAllowed = true,
            tollFailures = 0u,
            failedTollsAllowed = false,
            generation = 0u,
            lastRerouteMs = null,
            sim = null,
        )

    @Test fun cardShowsTheTurnOnAndJustOffTheRoute() {
        for (status in listOf(TripStatus.ON_ROUTE, TripStatus.OFF_ROUTE)) {
            val card = cardContent(snapshot(status)) as CardContent.Turn
            assertEquals(left, card.turn)
            assertEquals(300.0, card.distanceM, 0.0)
            assertEquals(listOf(TextLine(R.string.road_name, listOf("Rue Blatin"))), card.lines)
        }
    }

    @Test fun cardSaysWhyThereIsNoTurn() {
        fun message(s: TripSnapshot) = (cardContent(s) as CardContent.Message).text
        assertEquals(R.string.drive_waiting, message(snapshot(TripStatus.WAITING_FOR_FIX)))
        // In a tunnel: no frozen distance.
        assertEquals(R.string.drive_waiting, message(snapshot(TripStatus.GPS_LOST)))
        assertEquals(R.string.drive_rerouting, message(snapshot(TripStatus.REROUTING)))
        assertEquals(R.string.turn_arrive, message(snapshot(TripStatus.ARRIVED)))
        assertEquals(R.string.turn_continue, message(snapshot(TripStatus.ON_ROUTE, turn = null)))
    }

    @Test fun unknownRoadShowsTheActionInstead() {
        assertEquals(listOf(TextLine(R.string.turn_right)), cardLines(turn(TurnKind.RIGHT)))
    }

    /** The last leg on a car park or service road: not there yet. */
    @Test fun unnamedArrivalAheadIsTheDestination() {
        val card = cardContent(snapshot(TripStatus.ON_ROUTE, turn = arrive)) as CardContent.Turn
        assertEquals(listOf(TextLine(R.string.turn_destination)), card.lines)
        // Also what the pin and the "then" chip read aloud.
        assertEquals(TextLine(R.string.turn_destination), turnAction(arrive))
    }

    @Test fun roundaboutAlwaysSaysTheExit() {
        val exit = TextLine(R.string.turn_roundabout, listOf(TextLine(R.string.exit_2)))
        assertEquals(listOf(exit), cardLines(turn(TurnKind.ROUNDABOUT, exit = 2)))
        assertEquals(
            listOf(exit, TextLine(R.string.road_name, listOf("Rue Blatin"))),
            cardLines(turn(TurnKind.ROUNDABOUT, "Rue Blatin", exit = 2)),
        )
    }

    @Test fun thenChipOnlyNextToATurn() {
        assertEquals(arrive, thenTurn(snapshot(TripStatus.ON_ROUTE)))
        assertNull(thenTurn(snapshot(TripStatus.ON_ROUTE, then = null)))
        val without = listOf(
            TripStatus.WAITING_FOR_FIX, TripStatus.GPS_LOST, TripStatus.REROUTING, TripStatus.ARRIVED,
        )
        for (status in without) {
            assertNull(thenTurn(snapshot(status)))
        }
    }

    @Test fun arrivedTripHasNoFiguresLeft() {
        assertFalse(showsFigures(TripStatus.ARRIVED))
        (TripStatus.entries - TripStatus.ARRIVED).forEach { assertTrue(showsFigures(it)) }
    }

    @Test fun unknownSpeedIsNotZero() {
        assertEquals("0", speedText(0u))
        assertEquals("87", speedText(87u))
        assertEquals("–", speedText(null))
    }

    @Test fun tollStates() {
        assertEquals(R.string.toll_allowed, tollDescription(true))
        assertEquals(R.string.toll_avoided, tollDescription(false))
    }

    @Test fun tollFailureShowsOnce() {
        fun trip(failures: Int, allowed: Boolean) = snapshot(TripStatus.ON_ROUTE)
            .copy(
                tollFailures = failures.toUInt(),
                tollsAllowed = allowed,
                // The switch went back.
                failedTollsAllowed = !allowed,
            )
        // Avoiding them failed: they are allowed again.
        assertEquals(R.string.toll_failed_without, tollFailure(trip(0, false), trip(1, true)))
        assertEquals(R.string.toll_failed_with, tollFailure(trip(1, true), trip(2, false)))
        // The next reads of the same trip say nothing new.
        assertNull(tollFailure(trip(1, true), trip(1, true)))
        // A switch that worked, the first read, and a new trip.
        assertNull(tollFailure(trip(1, true), trip(1, false)))
        assertNull(tollFailure(null, trip(1, true)))
        assertNull(tollFailure(trip(2, true), trip(0, true)))
    }

    /** Tapped again before the failure was read: the switch has moved on since. */
    @Test fun tollFailureNamesTheChoiceThatFailed() {
        for (again in listOf(true, false)) {
            val before = snapshot(TripStatus.ON_ROUTE)
            val now = before.copy(tollFailures = 1u, tollsAllowed = again)
            assertEquals(R.string.toll_failed_without, tollFailure(before, now.copy(failedTollsAllowed = false)))
            assertEquals(R.string.toll_failed_with, tollFailure(before, now.copy(failedTollsAllowed = true)))
        }
    }

    @Test fun timeSpeedsCycle() {
        assertEquals(listOf(2u, 4u, 8u, 16u, 1u), listOf(1u, 2u, 4u, 8u, 16u).map(::nextTimeSpeed))
        assertEquals(1u, nextTimeSpeed(3u))
    }

    @Test fun leftGlyphsMirrorRightOnes() {
        val pairs = listOf(
            TurnKind.SLIGHT_LEFT to TurnKind.SLIGHT_RIGHT,
            TurnKind.LEFT to TurnKind.RIGHT,
            TurnKind.SHARP_LEFT to TurnKind.SHARP_RIGHT,
            TurnKind.EXIT_LEFT to TurnKind.EXIT_RIGHT,
            TurnKind.KEEP_LEFT to TurnKind.KEEP_RIGHT,
        )
        for ((l, r) in pairs) {
            assertEquals(glyph(r).shape, glyph(l).shape)
            assertTrue(glyph(l).mirrored)
            assertFalse(glyph(r).mirrored)
        }
        assertNotEquals(glyph(TurnKind.SLIGHT_RIGHT).shape, glyph(TurnKind.RIGHT).shape)
        assertNotEquals(glyph(TurnKind.SHARP_RIGHT).shape, glyph(TurnKind.RIGHT).shape)
    }

    /** The bits of core's `LaneDir` (crates/core/src/routing/tile.rs). */
    @Test fun laneBitsGiveTheirArrows() {
        fun arrows(bits: Int) = laneGlyphs(bits.toUShort())
        assertEquals(listOf(glyph(TurnKind.LEFT)), arrows(1))
        assertEquals(listOf(glyph(TurnKind.SLIGHT_LEFT)), arrows(1 shl 1))
        assertEquals(listOf(glyph(TurnKind.SHARP_LEFT)), arrows(1 shl 2))
        assertEquals(listOf(glyph(TurnKind.CONTINUE)), arrows(1 shl 3))
        assertEquals(listOf(glyph(TurnKind.RIGHT)), arrows(1 shl 4))
        assertEquals(listOf(glyph(TurnKind.SLIGHT_RIGHT)), arrows(1 shl 5))
        assertEquals(listOf(glyph(TurnKind.SHARP_RIGHT)), arrows(1 shl 6))
        assertEquals(listOf(glyph(TurnKind.U_TURN)), arrows(1 shl 7))
        assertEquals(listOf(glyph(TurnKind.SLIGHT_LEFT)), arrows(1 shl 8))
        assertEquals(listOf(glyph(TurnKind.SLIGHT_RIGHT)), arrows(1 shl 9))
        assertEquals(2, arrows((1 shl 3) or (1 shl 4)).size)
        // Nothing painted on the lane: straight on.
        assertEquals(listOf(glyph(TurnKind.CONTINUE)), arrows(0))
    }

    @Test fun cardNeverPrintsTheRoad() {
        assertFalse(cardContent(snapshot(TripStatus.ON_ROUTE)).toString().contains("Blatin"))
    }

    @Test fun theCarSitsInTheMiddleOfTheFreeMap() {
        assertEquals(0.5, puckX(780.dp, 0.dp, 0.dp), 1e-6)
        // A 340 dp column after a 40 dp cutout, nothing on the right.
        assertEquals(580.0 / 780, puckX(780.dp, 380.dp, 0.dp), 1e-6)
        assertEquals(0.5, puckX(0.dp, 0.dp, 0.dp), 1e-6)
    }

    @Test fun thePanelsLeaveMoreThanHalfOfAWideScreen() {
        assertEquals(351f, panelColumn(780.dp).value, 0.01f)
        assertEquals(400f, panelColumn(1200.dp).value, 0.01f)
    }

    @Test fun aRoundaboutIconPointsWhereTheExitGoes() {
        fun icon(deg: Int?) = glyph(
            TurnInfo(TurnKind.ROUNDABOUT, "", "", "", 2u.toUByte(), deg?.toShort(), emptyList()),
        )
        assertEquals(TurnGlyph(TurnShape.ROUNDABOUT, exitDeg = 0), icon(0))
        assertEquals(-90, icon(-90).exitDeg)
        assertEquals(60, icon(60).exitDeg)
        // Back where the car came from: beside its own road, on the same side.
        assertEquals(-145, icon(-178).exitDeg)
        assertEquals(145, icon(170).exitDeg)
        assertEquals(null, icon(null).exitDeg)
    }
}
