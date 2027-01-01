// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import org.brumie.app.R
import org.brumie.app.nav.TextLine
import org.brumie.app.search.searchHit
import org.brumie.ffi.HitKind
import org.brumie.ffi.SearchHit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private const val PHARMACY = 8
private const val PARKING = 29

private fun hit(
    kind: HitKind,
    name: String = "",
    house: String = "",
    street: String = "",
    town: String = "",
    detail: String = "",
    category: Int = 0,
) = searchHit(kind, name, house, street, town, detail).copy(category = category.toUShort())

class PlaceTextTest {
    private fun assertRow(en: String?, fr: String?, hit: SearchHit) {
        val line = hitRowLine(hit)
        assertEquals(en, line?.let(Strings.en::text))
        assertEquals(fr, line?.let(Strings.fr::text))
    }

    private fun assertTitle(en: String, fr: String, hit: SearchHit) {
        assertEquals(en, Strings.en.text(hitTitle(hit)))
        assertEquals(fr, Strings.fr.text(hitTitle(hit)))
    }

    @Test fun rowLines() {
        val pharmacy = hit(HitKind.PLACE, "Blatin", "18", "Rue Blatin", "Riom", category = PHARMACY)
        assertRow("Pharmacy, Rue Blatin", "Pharmacie, Rue Blatin", pharmacy)
        assertRow("Pharmacy, Riom", "Pharmacie, Riom", pharmacy.copy(street = ""))
        assertRow("Address, Riom", "Adresse, Riom", hit(HitKind.ADDRESS, "", "12", "Rue Blatin", "Riom", "63200"))
        assertRow("Street, Riom", "Rue, Riom", hit(HitKind.STREET, "Rue Blatin", town = "Riom", detail = "63200"))
        assertRow(
            "Town, Puy-de-Dôme",
            "Commune, Puy-de-Dôme",
            hit(HitKind.TOWN, "Riom", detail = "Puy-de-Dôme"),
        )
        assertRow("Area, Riom", "Secteur, Riom", hit(HitKind.AREA, "Le Colombier", town = "Riom"))

        // The resources and their arguments, not only the texts.
        assertEquals(
            TextLine(R.string.text_two, listOf(TextLine(R.string.category_8), "Rue Blatin")),
            hitRowLine(pharmacy),
        )
    }

    @Test fun titles() {
        assertTitle("Poste", "Poste", hit(HitKind.PLACE, "Poste", "3 bis", "Rue Blatin", "Riom"))
        assertTitle("12 Rue Blatin", "12 Rue Blatin", hit(HitKind.ADDRESS, "", "12", "Rue Blatin", "Riom"))
        assertTitle("Point on the map", "Point sur la carte", hit(HitKind.POINT))
    }

    @Test fun rowNeverHasADanglingComma() {
        for (kind in HitKind.entries) {
            for (mask in 0 until 16) {
                val hit = hit(
                    kind,
                    name = if (mask and 8 != 0) "Nom" else "",
                    street = if (mask and 1 != 0) "Rue Blatin" else "",
                    town = if (mask and 2 != 0) "Riom" else "",
                    detail = if (mask and 4 != 0) "63200" else "",
                )
                val title = Strings.en.text(hitTitle(hit))
                assertTrue("$kind $mask: blank title", title.isNotBlank())
                for (line in listOf(hitRowLine(hit)?.let(Strings.en::text), hitAddress(hit))) {
                    if (line == null) continue
                    assertTrue("$kind $mask: blank", line.isNotBlank())
                    assertFalse("$kind $mask: $line", line.contains(", ,"))
                    assertFalse("$kind $mask: $line", line.trim().startsWith(","))
                    assertFalse("$kind $mask: $line", line.trim().endsWith(","))
                }
                if (mask and 7 == 0) {
                    assertNull("$kind", hitRowLine(hit))
                    assertNull("$kind", hitAddress(hit))
                }
            }
        }
    }

    @Test fun unnamedPlaceShowsItsCategory() {
        assertTitle("Parking", "Parking", hit(HitKind.PLACE, category = PARKING))
        assertTitle("Place", "Lieu", hit(HitKind.PLACE))
        // With an address, still the category: and the row does not say it again.
        val parking = hit(HitKind.PLACE, street = "Rue Blatin", town = "Riom", category = PARKING)
        assertTitle("Parking", "Parking", parking)
        assertRow("Rue Blatin", "Rue Blatin", parking)
        // The town alone is not shown twice.
        val inTown = hit(HitKind.PLACE, town = "Riom")
        assertTitle("Place", "Lieu", inTown)
        assertRow("Riom", "Riom", inTown)
        // A named place known only by its category shows it.
        assertRow("Pharmacy", "Pharmacie", hit(HitKind.PLACE, "Blatin", category = PHARMACY))
    }

    @Test fun sheetAddresses() {
        assertEquals(
            "18 Rue Blatin, Clermont-Ferrand",
            hitAddress(hit(HitKind.PLACE, "Poste", "18", "Rue Blatin", "Clermont-Ferrand")),
        )
        assertEquals("63200 Riom", hitAddress(hit(HitKind.ADDRESS, "", "12", "Rue Blatin", "Riom", "63200")))
        assertEquals("63200 Riom", hitAddress(hit(HitKind.STREET, "Rue Blatin", town = "Riom", detail = "63200")))
        assertEquals("Puy-de-Dôme", hitAddress(hit(HitKind.TOWN, "Riom", detail = "Puy-de-Dôme")))
        assertEquals("Riom", hitAddress(hit(HitKind.AREA, "Le Colombier", town = "Riom")))
        assertNull(hitAddress(hit(HitKind.POINT)))
    }

    @Test fun everyCategoryHasItsNames() {
        for (id in 1..45) {
            assertNotNull("category $id", categoryName(id.toUShort()))
            assertNotNull("all of $id", categoryAll(id.toUShort()))
        }
        for (id in listOf(0, 46, 65535)) {
            assertNull(categoryName(id.toUShort()))
            assertNull(categoryAll(id.toUShort()))
        }
        assertEquals(45, (1..45).map { categoryName(it.toUShort()) }.toSet().size)
        assertEquals(45, (1..45).map { categoryAll(it.toUShort()) }.toSet().size)
        for (strings in listOf(Strings.en, Strings.fr)) {
            val names = (1..45).flatMap { listOf("category_$it", "category_all_$it") }
            assertEquals(emptyList<String>(), names - strings.keys)
        }
        assertEquals("All pharmacies nearby", Strings.en.get("category_all_8"))
        assertEquals("Toutes les pharmacies à proximité", Strings.fr.get("category_all_8"))
    }

    @Test fun aFullCategoryMayHaveMorePlaces() {
        assertEquals(listOf("0", "99", "100+"), listOf(0, 99, 100).map(::pinsCount))
    }
}
