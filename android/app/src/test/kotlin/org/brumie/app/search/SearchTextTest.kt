// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import org.junit.Assert.assertEquals
import org.junit.Test

class SearchTextTest {
    @Test fun contextUsesCommas() {
        assertEquals("Poste, Clermont-Ferrand", contextLine("Poste · Clermont-Ferrand"))
        assertEquals("63000 Clermont-Ferrand", contextLine("63000 Clermont-Ferrand"))
        assertEquals("", contextLine(""))
    }
}
