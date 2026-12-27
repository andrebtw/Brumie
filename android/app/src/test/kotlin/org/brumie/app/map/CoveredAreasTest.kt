// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Test

class CoveredAreasTest {
    private val sent = mutableListOf<List<Rect>>()
    private val areas = CoveredAreas { sent += it }

    @Test
    fun rectsAreInMapPxRoundedOut() {
        areas.mapOrigin(Offset(0f, 100f))
        areas.put("chip", Rect(10.4f, 120.6f, 200.2f, 180.1f))
        assertEquals(listOf(Rect(10f, 20f, 201f, 81f)), sent.last())
    }

    @Test
    fun onlyChangesAreSentAndEmptyRectsDropped() {
        areas.put("bar", Rect(0f, 0f, 1080f, 120f))
        areas.put("stats", Rect(0f, 0f, 0f, 0f))
        areas.put("bar", Rect(0f, 0f, 1080f, 120f))
        assertEquals(1, sent.size)
        areas.put("stats", Rect(900f, 200f, 1070f, 260f))
        assertEquals(listOf(Rect(0f, 0f, 1080f, 120f), Rect(900f, 200f, 1070f, 260f)), sent.last())
    }

    @Test
    fun removedElementsStopCovering() {
        areas.put("banner", Rect(16f, 1800f, 1064f, 1900f))
        areas.remove("banner")
        assertEquals(emptyList<Rect>(), sent.last())
        areas.remove("banner")
        assertEquals(2, sent.size)
    }
}
