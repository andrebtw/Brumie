// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.ui.graphics.Color
import org.brumie.app.R
import org.brumie.app.nav.TextLine
import org.brumie.ffi.RouteCardInfo
import org.brumie.ffi.RouteKind

/** A route type as it is always shown: its name, icon and color. [ink] is drawn on [color]. */
data class RouteStyle(@StringRes val name: Int, @DrawableRes val icon: Int, val color: Color, val ink: Color)

/** Text on gold. */
private val DarkInk = Color(0xFF2B2F36)

/** The colors of `docs/design/README.md`, as on the map. */
fun RouteKind.style(): RouteStyle = when (this) {
    RouteKind.FASTEST ->
        RouteStyle(R.string.route_fastest, R.drawable.ic_route_lightning, Color(0xFFE3B505), DarkInk)
    RouteKind.ECO ->
        RouteStyle(R.string.route_eco, R.drawable.ic_route_leaf, Color(0xFF1FA463), Color.White)
    RouteKind.SHORTEST ->
        RouteStyle(R.string.route_shortest, R.drawable.ic_route_double_arrow, Color(0xFF0FB5C9), Color.White)
    RouteKind.SIMPLEST ->
        RouteStyle(R.string.route_simplest, R.drawable.ic_route_straight_arrow, Color(0xFF8C97A6), Color.White)
}

/** Less fuel saved than this is not worth saying. */
private const val MIN_SAVED_L = 0.1

/** The note of a route card, to join with ", ": its types, "tolls", the fuel saved. */
fun cardNote(card: RouteCardInfo): List<TextLine> = buildList {
    card.kinds.forEach { add(TextLine(it.style().name)) }
    if (card.usesTolls) add(TextLine(R.string.route_tolls))
    if (card.fuelSavedL >= MIN_SAVED_L) add(TextLine(R.string.route_fuel_saved, listOf(card.fuelSavedL)))
}
