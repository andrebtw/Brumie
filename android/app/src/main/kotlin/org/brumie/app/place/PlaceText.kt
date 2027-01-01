// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import androidx.annotation.StringRes
import org.brumie.app.R
import org.brumie.app.nav.MAX_CATEGORY_HITS
import org.brumie.app.nav.TextLine
import org.brumie.ffi.HitKind
import org.brumie.ffi.SearchHit

// The texts of a place, built from the fields of its hit. A field is empty when it is unknown.

/** "12 Rue Blatin", or the street alone; empty without a street. */
private fun streetAddress(hit: SearchHit): String =
    if (hit.street.isEmpty()) "" else "${hit.house} ${hit.street}".trim()

private fun known(vararg parts: String): String = parts.filter { it.isNotEmpty() }.joinToString(", ")

@StringRes
private fun kindName(kind: HitKind): Int = when (kind) {
    HitKind.TOWN -> R.string.hit_town
    HitKind.STREET -> R.string.hit_street
    HitKind.ADDRESS -> R.string.hit_address
    HitKind.AREA -> R.string.hit_area
    HitKind.PLACE -> R.string.hit_place
    HitKind.POINT -> R.string.hit_point
}

private fun plain(text: String) = TextLine(R.string.text_plain, listOf(text))

/**
 * The name, else the address; an unnamed place shows its category. Never blank: the kind of
 * hit ("Place") when nothing else is known. Never the town, which the row line shows.
 */
fun hitTitle(hit: SearchHit): TextLine {
    if (hit.kind == HitKind.POINT) return TextLine(R.string.hit_point)
    if (hit.name.isNotEmpty()) return plain(hit.name)
    if (hit.kind == HitKind.PLACE) return TextLine(categoryName(hit.category) ?: R.string.hit_place)
    val address = streetAddress(hit)
    return if (address.isEmpty()) TextLine(kindName(hit.kind)) else plain(address)
}

/**
 * The second line of a result row: what the hit is, then where ("Pharmacy, Rue Blatin",
 * "Town, Puy-de-Dôme"). What the title already says is left out. Null when nothing is left.
 */
fun hitRowLine(hit: SearchHit): TextLine? {
    val where = when (hit.kind) {
        HitKind.TOWN -> hit.detail
        HitKind.PLACE -> hit.street.ifEmpty { hit.town }
        HitKind.STREET, HitKind.ADDRESS, HitKind.AREA -> hit.town
        HitKind.POINT -> ""
    }
    val what = when (hit.kind) {
        // An unnamed place has its category as title; a named one without a category has none.
        HitKind.PLACE -> categoryName(hit.category)?.takeIf { hit.name.isNotEmpty() }
        else -> kindName(hit.kind)
    }
    return when {
        where.isEmpty() -> what?.takeIf { hit.kind == HitKind.PLACE }?.let { TextLine(it) }
        what == null -> plain(where)
        else -> TextLine(R.string.text_two, listOf(TextLine(what), where))
    }
}

/** The address on the place sheet, without what the title shows. Null when unknown. */
fun hitAddress(hit: SearchHit): String? = when (hit.kind) {
    HitKind.PLACE -> known(streetAddress(hit), hit.town)
    // The title shows the street: the postcode and the town.
    HitKind.STREET, HitKind.ADDRESS -> "${hit.detail} ${hit.town}".trim()
    HitKind.TOWN -> hit.detail
    HitKind.AREA -> hit.town
    HitKind.POINT -> ""
}.ifEmpty { null }

/** How many pins a category has on the map. At the most it shows, there may be more places. */
internal fun pinsCount(places: Int): String =
    if (places < MAX_CATEGORY_HITS.toInt()) "$places" else "$MAX_CATEGORY_HITS+"
