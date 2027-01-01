// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.graphics.Rect
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** Search, a category's pins, a place sheet, and Back from each. */
@RunWith(AndroidJUnit4::class)
class BrowseFlowTest {
    private val app = AppDriver()

    @Test
    fun category_place_and_back() = app.launch { scenario ->
        app.click("search_pill")
        app.type("search_field", "pharmacie")
        app.click("category_row")
        app.waitFor("the bar of the pins", 5_000) { app.find("pins_bar") }
        val count = app.waitFor("how many", 5_000) { app.find("pins_count")?.text }
        assertTrue("some pins", count.toString().removeSuffix("+").toInt() > 0)

        back(scenario)
        app.click("search_row")
        val directions = width("directions")
        assertTrue("shown", directions > 0)
        assertEquals("equal buttons", directions.toFloat(), width("go").toFloat(), 1f)
        assertNull("the pins went with their bar", app.find("pins_bar"))

        back(scenario)
        app.waitFor("the search", 5_000) { app.find("search_field") }
        back(scenario)
        app.waitFor("the Search bar", 5_000) { app.find("search_pill") }
        assertNull("no sheet left", app.find("go"))
    }

    /** Not a key: an open keyboard would take it. */
    private fun back(scenario: ActivityScenario<MainActivity>) {
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
    }

    private fun width(tag: String): Int {
        val node = app.waitFor(tag, 5_000) { app.find(tag) }
        return Rect().also(node::getBoundsInScreen).width()
    }
}
