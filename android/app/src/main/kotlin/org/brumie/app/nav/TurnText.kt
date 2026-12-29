// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.nav

import androidx.annotation.StringRes
import org.brumie.app.R
import org.brumie.ffi.TurnInfo
import org.brumie.ffi.TurnKind

/**
 * A string resource and its format arguments. An argument that is itself a [TextLine] (a
 * roundabout exit's ordinal) is resolved first: read a line with [text].
 */
data class TextLine(@StringRes val id: Int, val args: List<Any> = emptyList()) {
    /** The text, with [getString] reading a resource: `line.text(resources::getString)`. */
    fun text(getString: (Int, Array<Any>) -> String): String {
        val resolved = args.map { if (it is TextLine) it.text(getString) else it }
        return getString(id, resolved.toTypedArray())
    }

    /** Arguments can be road names, which tell where the route goes: never printed. */
    override fun toString(): String = "TextLine(<hidden>)"
}

/** "1st" to "9th", in the order of the exits. */
private val EXIT_ORDINALS = intArrayOf(
    R.string.exit_1, R.string.exit_2, R.string.exit_3,
    R.string.exit_4, R.string.exit_5, R.string.exit_6,
    R.string.exit_7, R.string.exit_8, R.string.exit_9,
)

/** What to do at [turn], still ahead: "Turn right", "Take the 2nd exit", "Destination"… */
fun turnAction(turn: TurnInfo): TextLine = when (turn.kind) {
    TurnKind.DEPART -> TextLine(R.string.turn_depart)
    TurnKind.ARRIVE -> TextLine(R.string.turn_destination)
    TurnKind.CONTINUE -> TextLine(R.string.turn_continue)
    TurnKind.SLIGHT_LEFT -> TextLine(R.string.turn_slight_left)
    TurnKind.LEFT -> TextLine(R.string.turn_left)
    TurnKind.SHARP_LEFT -> TextLine(R.string.turn_sharp_left)
    TurnKind.SLIGHT_RIGHT -> TextLine(R.string.turn_slight_right)
    TurnKind.RIGHT -> TextLine(R.string.turn_right)
    TurnKind.SHARP_RIGHT -> TextLine(R.string.turn_sharp_right)
    TurnKind.U_TURN -> TextLine(R.string.turn_u_turn)
    TurnKind.ROUNDABOUT -> roundabout(turn.roundaboutExit.toInt())
    TurnKind.EXIT_LEFT -> TextLine(R.string.turn_exit_left)
    TurnKind.EXIT_RIGHT -> TextLine(R.string.turn_exit_right)
    TurnKind.MERGE -> TextLine(R.string.turn_merge)
    TurnKind.KEEP_LEFT -> TextLine(R.string.turn_keep_left)
    TurnKind.KEEP_RIGHT -> TextLine(R.string.turn_keep_right)
}

private fun roundabout(exit: Int): TextLine {
    if (exit == 0) return TextLine(R.string.turn_roundabout_no_exit)
    val ordinal = EXIT_ORDINALS.getOrNull(exit - 1)
        ?.let { TextLine(it) }
        ?: TextLine(R.string.exit_n, listOf(exit))
    return TextLine(R.string.turn_roundabout, listOf(ordinal))
}

/** The road [turn] leads to: its name, else its number, else where it goes. Null: unknown. */
fun turnRoad(turn: TurnInfo): TextLine? = when {
    turn.street.isNotEmpty() -> TextLine(R.string.road_name, listOf(turn.street))
    turn.roadRef.isNotEmpty() -> TextLine(R.string.road_name, listOf(turn.roadRef))
    turn.toward.isNotEmpty() -> TextLine(R.string.road_toward, listOf(turn.toward))
    else -> null
}
