// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import org.brumie.ffi.GeoPoint
import org.brumie.ffi.HitKind
import org.brumie.ffi.PlaceIcon
import org.brumie.ffi.SearchHit
import org.junit.Assert.assertEquals
import org.junit.Test

/** A hit at 0, 0 with these texts. */
internal fun searchHit(
    kind: HitKind,
    name: String = "",
    house: String = "",
    street: String = "",
    town: String = "",
    detail: String = "",
    place: GeoPoint = GeoPoint(0.0, 0.0),
) = SearchHit(kind, 0u, PlaceIcon.OTHER, name, house, street, town, detail, place, 0.0)

class SearchTextTest {
    private fun assertRow(title: String, context: String, hit: SearchHit) {
        assertEquals(title, titleLine(hit))
        assertEquals(context, contextLine(hit))
    }

    @Test fun rowsAreBuiltFromTheFields() {
        assertRow("Clermont-Ferrand", "Puy-de-Dôme", searchHit(HitKind.TOWN, "Clermont-Ferrand", detail = "Puy-de-Dôme"))
        assertRow(
            "12 Rue Blatin",
            "63000 Clermont-Ferrand",
            searchHit(HitKind.ADDRESS, "", "12", "Rue Blatin", "Clermont-Ferrand", "63000"),
        )
        assertRow(
            "Poste",
            "3 bis Rue Blatin, Clermont-Ferrand",
            searchHit(HitKind.PLACE, "Poste", "3 bis", "Rue Blatin", "Clermont-Ferrand"),
        )
        assertRow("Rue Blatin", "Royat", searchHit(HitKind.PLACE, street = "Rue Blatin", town = "Royat"))
        assertEquals("Royat", titleLine(searchHit(HitKind.PLACE, town = "Royat")))
    }
}
