// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith

/** Search, Directions, the route cards, Start, End, with a simulated drive on the Clermont fixture. */
@RunWith(AndroidJUnit4::class)
class RouteFlowTest {
    private val app = AppDriver()

    @Test
    fun directions_tolls_start_end() = app.launch {
        app.click("menu")
        app.click("sim_switch")
        app.click("search_pill")
        app.type("search_field", "jaude")
        app.click("search_row")
        app.click("directions")
        app.waitFor("a card", 5_000) { app.find("route_card") }

        // The old cards go in the same frame as the switch changes.
        fun tolls() = app.find("route_tolls")?.contentDescription?.toString()
        val before = app.waitFor("the toll switch", 5_000) { tolls() }
        app.click("route_tolls")
        app.waitFor("the switch to change", 5_000) { tolls()?.takeIf { it != before } }
        app.waitFor("a card without tolls", 5_000) { app.find("route_card") }

        app.waitFor("Start", 5_000) { app.find("route_start")?.takeIf { it.isEnabled } }
        app.click("route_start")
        app.waitFor("a turn on the card", 10_000) { app.find("turn_card")?.takeIf(app::showsDistance) }
        assertNull("the selector is gone", app.find("route_card"))
        app.click("end")
        app.waitFor("the Search bar", 5_000) { app.find("search_pill") }
        assertNull("no turn card after End", app.find("turn_card"))
    }
}
