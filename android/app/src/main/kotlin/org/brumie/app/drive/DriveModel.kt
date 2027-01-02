// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.annotation.StringRes
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceAtMost
import androidx.compose.ui.unit.dp
import org.brumie.app.R
import org.brumie.app.nav.TextLine
import org.brumie.app.nav.turnAction
import org.brumie.app.nav.turnRoad
import org.brumie.ffi.TripSnapshot
import org.brumie.ffi.TripStatus
import org.brumie.ffi.TurnInfo
import org.brumie.ffi.TurnKind

// What the driving screen shows for a trip snapshot. No Android and no drawing here.

/** The width of the panels' column on a screen wider than high, [available] without the insets. */
fun panelColumn(available: Dp): Dp = (available * 0.45f).coerceAtMost(400.dp)

/**
 * The middle of the map part nothing covers, as a fraction of the map's [width]: [left] and
 * [right] are what the panels and the insets take at its sides.
 */
fun puckX(width: Dp, left: Dp, right: Dp): Double =
    if (width > 0.dp) (((left + (width - right)) / 2) / width).toDouble() else 0.5

/** What the card at the top says. */
sealed interface CardContent {
    data class Message(@StringRes val text: Int) : CardContent

    class Turn(val turn: TurnInfo, val distanceM: Double) : CardContent {
        /** The text under the distance. */
        val lines: List<TextLine> = cardLines(turn)
    }
}

fun cardContent(s: TripSnapshot): CardContent = when (s.status) {
    TripStatus.WAITING_FOR_FIX, TripStatus.GPS_LOST -> CardContent.Message(R.string.drive_waiting)
    TripStatus.REROUTING -> CardContent.Message(R.string.drive_rerouting)
    TripStatus.ARRIVED -> CardContent.Message(R.string.turn_arrive)
    // Just off the route, the turn stays until a new route is asked for.
    TripStatus.ON_ROUTE, TripStatus.OFF_ROUTE ->
        s.turn?.let { CardContent.Turn(it, s.distanceToTurnM) }
            ?: CardContent.Message(R.string.turn_continue)
}

/**
 * The road the turn leads to, or what to do when it has no name. A roundabout always says
 * which exit: its icon cannot.
 */
fun cardLines(turn: TurnInfo): List<TextLine> {
    val road = turnRoad(turn)
    return when {
        road == null -> listOf(turnAction(turn))
        turn.kind == TurnKind.ROUNDABOUT -> listOf(turnAction(turn), road)
        else -> listOf(road)
    }
}

/** The maneuver after the one on the card, if the card shows one. */
fun thenTurn(s: TripSnapshot): TurnInfo? =
    if (cardContent(s) is CardContent.Turn) s.thenTurn else null

/** Arrival time, time and distance left: nothing is left once arrived. */
fun showsFigures(status: TripStatus): Boolean = status != TripStatus.ARRIVED

/** The speed in km/h; a dash when the GPS gives none. */
fun speedText(kmh: UShort?): String = kmh?.toString() ?: "–"

@StringRes
fun tollDescription(allowed: Boolean): Int =
    if (allowed) R.string.toll_allowed else R.string.toll_avoided

/**
 * What to say when a toll switch found no route between two reads of the trip, [before] and
 * [now]. Not told from the switch itself: it may have been tapped again since.
 */
@StringRes
fun tollFailure(before: TripSnapshot?, now: TripSnapshot): Int? = when {
    before == null || now.tollFailures <= before.tollFailures -> null
    now.failedTollsAllowed -> R.string.toll_failed_with
    else -> R.string.toll_failed_without
}

private val TIME_SPEEDS = listOf(1u, 2u, 4u, 8u, 16u)

/** The simulated drive's time speed after [speed]; after the last, the first again. */
fun nextTimeSpeed(speed: UInt): UInt =
    TIME_SPEEDS[(TIME_SPEEDS.indexOf(speed) + 1) % TIME_SPEEDS.size]

enum class TurnShape { STRAIGHT, SLIGHT, NORMAL, SHARP, U_TURN, ROUNDABOUT, FORK, MERGE, PIN }

/**
 * A turn icon: [shape] drawn to the right, or [mirrored] to the left. A roundabout is drawn with
 * its exit at [exitDeg] from straight on, positive to the right; without an exit when null.
 */
data class TurnGlyph(val shape: TurnShape, val mirrored: Boolean = false, val exitDeg: Int? = null)

/** The icon of [turn]: a roundabout's exit points where the road goes. */
fun glyph(turn: TurnInfo): TurnGlyph =
    glyph(turn.kind).copy(exitDeg = turn.roundaboutTurnDeg?.toInt()?.coerceIn(-MAX_EXIT_DEG, MAX_EXIT_DEG))

/** Further round, the exit would be drawn over the road the car comes from. */
private const val MAX_EXIT_DEG = 145

fun glyph(kind: TurnKind): TurnGlyph = when (kind) {
    TurnKind.DEPART, TurnKind.CONTINUE -> TurnGlyph(TurnShape.STRAIGHT)
    TurnKind.ARRIVE -> TurnGlyph(TurnShape.PIN)
    TurnKind.SLIGHT_LEFT -> TurnGlyph(TurnShape.SLIGHT, mirrored = true)
    TurnKind.LEFT -> TurnGlyph(TurnShape.NORMAL, mirrored = true)
    TurnKind.SHARP_LEFT -> TurnGlyph(TurnShape.SHARP, mirrored = true)
    TurnKind.SLIGHT_RIGHT -> TurnGlyph(TurnShape.SLIGHT)
    TurnKind.RIGHT -> TurnGlyph(TurnShape.NORMAL)
    TurnKind.SHARP_RIGHT -> TurnGlyph(TurnShape.SHARP)
    // Traffic drives on the right: a U-turn goes left.
    TurnKind.U_TURN -> TurnGlyph(TurnShape.U_TURN, mirrored = true)
    TurnKind.ROUNDABOUT -> TurnGlyph(TurnShape.ROUNDABOUT)
    TurnKind.EXIT_LEFT, TurnKind.KEEP_LEFT -> TurnGlyph(TurnShape.FORK, mirrored = true)
    TurnKind.EXIT_RIGHT, TurnKind.KEEP_RIGHT -> TurnGlyph(TurnShape.FORK)
    TurnKind.MERGE -> TurnGlyph(TurnShape.MERGE)
}

/** Core's `LaneDir` bits (crates/core/src/routing/tile.rs), lowest first. */
private val LANE_GLYPHS = listOf(
    glyph(TurnKind.LEFT),
    glyph(TurnKind.SLIGHT_LEFT),
    glyph(TurnKind.SHARP_LEFT),
    glyph(TurnKind.CONTINUE),
    glyph(TurnKind.RIGHT),
    glyph(TurnKind.SLIGHT_RIGHT),
    glyph(TurnKind.SHARP_RIGHT),
    glyph(TurnKind.U_TURN),
    // Merging lanes.
    glyph(TurnKind.SLIGHT_LEFT),
    glyph(TurnKind.SLIGHT_RIGHT),
)

/** The arrows of a lane, drawn over each other. A lane without any goes straight on. */
fun laneGlyphs(directions: UShort): List<TurnGlyph> =
    LANE_GLYPHS.filterIndexed { bit, _ -> directions.toInt() shr bit and 1 == 1 }
        .distinct()
        .ifEmpty { listOf(glyph(TurnKind.CONTINUE)) }
