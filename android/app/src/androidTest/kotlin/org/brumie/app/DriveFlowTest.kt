// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith

/** Search, Go, drive, End, with a simulated drive on the Clermont fixture. */
@RunWith(AndroidJUnit4::class)
class DriveFlowTest {
    private val app = AppDriver()

    private companion object {
        val DISTANCE = Regex("""\d+([.,]\d)? k?m""")
    }

    @Test
    fun search_go_drive_end() = app.launch {
        app.click("menu")
        app.click("sim_switch")
        app.click("search_pill")
        app.type("search_field", "jaude")
        app.click("search_row")
        app.click("go")
        // The card shows a distance only once the simulated car has sent a fix: before, it
        // says that it waits for one.
        app.waitFor("a turn on the card", 10_000) { app.find("turn_card")?.takeIf(::showsDistance) }
        assertNull("no Search bar while driving", app.find("search_pill"))
        app.click("end")
        app.waitFor("the Search bar", 5_000) { app.find("search_pill") }
        assertNull("no turn card after End", app.find("turn_card"))
    }

    /** "160 m", "1,2 km": on [node] or in it. */
    private fun showsDistance(node: AccessibilityNodeInfo): Boolean =
        node.text?.let { DISTANCE.matches(it) } == true ||
            (0 until node.childCount).any { i -> node.getChild(i)?.let(::showsDistance) == true }
}
