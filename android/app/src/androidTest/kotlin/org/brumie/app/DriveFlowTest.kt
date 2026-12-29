// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.accessibilityservice.AccessibilityServiceInfo
import android.os.Bundle
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.brumie.app.map.MapDebug
import org.brumie.app.pack.PackStore
import org.brumie.ffi.openPack
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Search, Go, drive, End, with a simulated drive on the Clermont fixture. The screen is read
 * and tapped through accessibility: elements are found by their test tag, in any language.
 */
@RunWith(AndroidJUnit4::class)
class DriveFlowTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val automation = instrumentation.uiAutomation

    @Before
    fun setUp() {
        val app = instrumentation.targetContext
        // Where BrumieApp keeps its pack.
        val store = PackStore(File(app.filesDir, "packs")) { f -> openPack(f.path) }
        instrumentation.context.assets.open("clermont.brumiepack").use { input ->
            store.install(input) {}.close()
        }
        automation.serviceInfo = automation.serviceInfo.apply {
            flags = flags or AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS or
                AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS
        }
    }

    @Test
    fun search_go_drive_end() {
        ActivityScenario.launch(MainActivity::class.java).use {
            waitFor("first frame", 15_000) {
                MapDebug.current?.takeIf { it.framesRendered() > 0uL }
            }
            click("sim_switch")
            click("search_pill")
            type("search_field", "jaude")
            click("search_row")
            click("go")
            waitFor("the turn card", 10_000) { find("turn_card") }
            assertNull("no Search pill while driving", find("search_pill"))
            click("end")
            waitFor("the Search pill", 5_000) { find("search_pill") }
            assertNull("no turn card after End", find("turn_card"))
        }
    }

    private fun click(tag: String) = act(tag, AccessibilityNodeInfo.ACTION_CLICK, null)

    private fun type(tag: String, text: String) {
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
        }
        act(tag, AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    }

    /** Waits for the element, then acts on it; again if it was replaced meanwhile. */
    private fun act(tag: String, action: Int, args: Bundle?) {
        waitFor("$tag to act on", 5_000) { find(tag)?.takeIf { it.performAction(action, args) } }
    }

    private fun find(tag: String): AccessibilityNodeInfo? =
        automation.rootInActiveWindow?.let { find(it, tag) }

    /** The first element tagged [tag], from the top. */
    private fun find(node: AccessibilityNodeInfo, tag: String): AccessibilityNodeInfo? {
        if (node.viewIdResourceName == tag) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child -> find(child, tag) }?.let { return it }
        }
        return null
    }

    private fun <T : Any> waitFor(what: String, timeoutMs: Long, probe: () -> T?): T {
        val end = SystemClock.uptimeMillis() + timeoutMs
        while (SystemClock.uptimeMillis() < end) {
            probe()?.let { return it }
            SystemClock.sleep(50)
        }
        return probe() ?: throw AssertionError("timed out waiting for $what")
    }
}
