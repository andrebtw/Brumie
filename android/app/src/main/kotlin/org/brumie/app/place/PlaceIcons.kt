// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import androidx.annotation.DrawableRes
import androidx.compose.ui.graphics.Color
import org.brumie.app.R
import org.brumie.ffi.PlaceIcon

/** The disc of a place: a white symbol ([icon], null for a plain disc) on [color]. */
data class IconStyle(@DrawableRes val icon: Int?, val color: Color)

private val Eatery = Color(0xFF9A7B4F)

/** As on the map (`docs/design/README.md`). */
fun PlaceIcon.style(): IconStyle = when (this) {
    PlaceIcon.PHARMACY -> IconStyle(R.drawable.ic_poi_pharmacy, Color(0xFF2E8B57))
    PlaceIcon.GROCERY -> IconStyle(R.drawable.ic_poi_grocery, Color(0xFF7A6A9E))
    PlaceIcon.BAKERY -> IconStyle(R.drawable.ic_poi_bakery, Eatery)
    PlaceIcon.RESTAURANT -> IconStyle(R.drawable.ic_poi_restaurant, Eatery)
    PlaceIcon.FUEL -> IconStyle(R.drawable.ic_poi_fuel, Color(0xFF5B6472))
    PlaceIcon.PARKING -> IconStyle(R.drawable.ic_poi_parking, Color(0xFF3D63C9))
    PlaceIcon.OTHER -> IconStyle(null, Color(0xFF7D8590))
}
