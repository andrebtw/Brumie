// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.accessibilityservice.AccessibilityServiceInfo
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.brumie.app.map.MapDebug
import org.brumie.app.pack.PackStore
import org.brumie.ffi.openPack

/**
 * The app on the Clermont fixture, read and tapped through accessibility: elements are found by
 * their test tag, in any language.
 */
class AppDriver {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val automation = instrumentation.uiAutomation

    /** Installs the fixture and runs [block] once the map is drawn. */
    fun launch(block: (ActivityScenario<MainActivity>) -> Unit) {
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
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            waitFor("first frame", 15_000) {
                MapDebug.current?.takeIf { it.framesRendered() > 0uL }
            }
            block(scenario)
        }
    }

    fun click(tag: String) = act(tag, AccessibilityNodeInfo.ACTION_CLICK, null)

    fun type(tag: String, text: String) {
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
        }
        act(tag, AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    }

    /** Waits for the element, then acts on it; again if it was replaced meanwhile. */
    private fun act(tag: String, action: Int, args: Bundle?) {
        waitFor("$tag to act on", 5_000) { find(tag)?.takeIf { it.performAction(action, args) } }
    }

    /**
     * The element as it is now. UiAutomation keeps the elements it has read, and may miss that
     * one changed or came.
     */
    fun find(tag: String): AccessibilityNodeInfo? {
        if (CLEARS_CACHE) automation.clearCache()
        return automation.rootInActiveWindow?.let(::fresh)?.let { find(it, tag) }
    }

    /** [node] read again; null when it is gone. */
    private fun fresh(node: AccessibilityNodeInfo): AccessibilityNodeInfo? =
        node.takeIf { CLEARS_CACHE || it.refresh() }

    /** The first element tagged [tag], from the top. */
    private fun find(node: AccessibilityNodeInfo, tag: String): AccessibilityNodeInfo? {
        if (node.viewIdResourceName == tag) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let(::fresh)?.let { child -> find(child, tag) }?.let { return it }
        }
        return null
    }

    /** "160 m", "1,2 km": on [node] or in it. */
    fun showsDistance(node: AccessibilityNodeInfo): Boolean =
        node.text?.let { DISTANCE.matches(it) } == true ||
            (0 until node.childCount).any { i ->
                node.getChild(i)?.let(::fresh)?.let(::showsDistance) == true
            }

    fun <T : Any> waitFor(what: String, timeoutMs: Long, probe: () -> T?): T {
        val end = SystemClock.uptimeMillis() + timeoutMs
        while (SystemClock.uptimeMillis() < end) {
            probe()?.let { return it }
            SystemClock.sleep(50)
        }
        return probe() ?: throw AssertionError("timed out waiting for $what")
    }

    private companion object {
        /** Before Android 14 the cache can't be cleared: each element is read again instead. */
        val CLEARS_CACHE = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        val DISTANCE = Regex("""\d+([.,]\d)? k?m""")
    }
}
