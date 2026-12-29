// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.hypot

/** The side of the square the shapes below are drawn in. */
private const val BOX = 36f

/** The arrow of a maneuver. Give it a square [modifier]; [description] is read aloud. */
@Composable
fun ManeuverIcon(
    glyph: TurnGlyph,
    modifier: Modifier = Modifier,
    description: String? = null,
    color: Color = Color.White,
    stroke: Dp = 3.dp,
) {
    val semantics =
        if (description == null) Modifier else Modifier.semantics { contentDescription = description }
    Canvas(modifier.then(semantics)) { drawGlyph(glyph, color, stroke.toPx()) }
}

/** Draws [glyph] as large as fits, centered, with strokes of [strokePx]. */
internal fun DrawScope.drawGlyph(glyph: TurnGlyph, color: Color, strokePx: Float) {
    val unit = size.minDimension / BOX
    translate((size.width - BOX * unit) / 2, (size.height - BOX * unit) / 2) {
        scale(if (glyph.mirrored) -1f else 1f, 1f, pivot = Offset(BOX * unit / 2, 0f)) {
            GlyphPen(this, unit, color, strokePx).draw(glyph.shape)
        }
    }
}

/** Draws the right-hand shapes, in a [BOX] × [BOX] square with the car coming from below. */
private class GlyphPen(
    private val scope: DrawScope,
    private val unit: Float,
    private val color: Color,
    strokePx: Float,
) {
    private val stroke = Stroke(strokePx, cap = StrokeCap.Round, join = StrokeJoin.Round)

    fun draw(shape: TurnShape) {
        when (shape) {
            TurnShape.STRAIGHT -> {
                line { move(18f, 32f); to(18f, 5f) }
                head(18f, 5f, 0f, -1f)
            }
            TurnShape.SLIGHT -> {
                line { move(12f, 32f); to(12f, 21f); to(26f, 7f) }
                head(26f, 7f, 1f, -1f)
            }
            TurnShape.NORMAL -> {
                line { move(9f, 32f); to(9f, 20f); quad(9f, 13f, 16f, 13f); to(30f, 13f) }
                head(30f, 13f, 1f, 0f)
            }
            TurnShape.SHARP -> {
                line { move(10f, 32f); to(10f, 7f); to(27f, 24f) }
                head(27f, 24f, 1f, 1f)
            }
            TurnShape.U_TURN -> {
                line { move(10f, 32f); to(10f, 14f); cubic(10f, 3f, 26f, 3f, 26f, 14f); to(26f, 26f) }
                head(26f, 26f, 0f, 1f)
            }
            TurnShape.ROUNDABOUT -> {
                ring(13f, 15f, 7.5f)
                line { move(13f, 33f); to(13f, 22.5f) }
                line { move(20.5f, 15f); to(33f, 15f) }
                head(33f, 15f, 1f, 0f)
            }
            TurnShape.FORK -> {
                // The branch not taken, faint.
                line(0.5f) { move(16f, 21f); to(7f, 8f) }
                line { move(16f, 32f); to(16f, 21f); to(28f, 7f) }
                head(28f, 7f, 12f, -14f)
            }
            TurnShape.MERGE -> {
                line(0.5f) { move(8f, 32f); to(8f, 28f); to(20f, 17f) }
                line { move(20f, 32f); to(20f, 5f) }
                head(20f, 5f, 0f, -1f)
            }
            TurnShape.PIN -> {
                line {
                    move(18f, 33f)
                    cubic(12f, 24f, 8f, 19f, 8f, 13f)
                    cubic(8f, 0f, 28f, 0f, 28f, 13f)
                    cubic(28f, 19f, 24f, 24f, 18f, 33f)
                }
                ring(18f, 13f, 3f)
            }
        }
    }

    private fun line(alpha: Float = 1f, points: PathPen.() -> Unit) {
        val path = Path()
        PathPen(path, unit).points()
        scope.drawPath(path, color, alpha, stroke)
    }

    private fun ring(x: Float, y: Float, radius: Float) =
        scope.drawCircle(color, radius * unit, Offset(x * unit, y * unit), style = stroke)

    /** An arrow head with its tip at ([x], [y]), pointing along ([dx], [dy]). */
    private fun head(x: Float, y: Float, dx: Float, dy: Float) {
        val length = hypot(dx, dy)
        val (ux, uy) = dx / length to dy / length
        val back = 6.5f
        line {
            move(x - back * (ux - uy), y - back * (uy + ux))
            to(x, y)
            to(x - back * (ux + uy), y - back * (uy - ux))
        }
    }
}

/** [Path] in the glyph square's units. */
private class PathPen(private val path: Path, private val unit: Float) {
    fun move(x: Float, y: Float) = path.moveTo(x * unit, y * unit)

    fun to(x: Float, y: Float) = path.lineTo(x * unit, y * unit)

    fun quad(x1: Float, y1: Float, x: Float, y: Float) =
        path.quadraticTo(x1 * unit, y1 * unit, x * unit, y * unit)

    fun cubic(x1: Float, y1: Float, x2: Float, y2: Float, x: Float, y: Float) =
        path.cubicTo(x1 * unit, y1 * unit, x2 * unit, y2 * unit, x * unit, y * unit)
}
