// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.app.Activity
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.Surface
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Asks for the display's highest refresh rate (120 Hz on the S23) while the map moves, and
 * nothing while it is still. Samsung's adaptive mode keeps an app at 60 Hz without the hint,
 * and the hint held while still would keep the panel at 120 Hz for nothing (battery).
 *
 * Two hints, both raised and cleared together: the window's preferred display mode and the
 * map surface's frame rate (API 30+).
 *
 * [active] is called when a frame is requested (the first finger down asks for one, so the
 * ramp-up starts before the first pan frame) or a polled frame finds the map moving, [idle]
 * once the map has stopped and stayed still for the hold (see [RenderThread]). Both may be called from any thread and
 * cost one atomic operation unless the state changes. The hints themselves change on the main
 * thread, which window attributes require.
 */
class RefreshRateVote(private val activity: Activity) {
    private val main = Handler(Looper.getMainLooper())

    /** The state asked for; the main thread applies whatever it is when it runs. */
    private val wanted = AtomicBoolean(false)

    // Main thread only.
    private var surface: Surface? = null
    private var applied = false
    private var closed = false

    /** The fastest mode at the current resolution, looked up at each ramp-up (the resolution
     * can change in settings), or null if none is known. */
    private var fastMode: Display.Mode? = null

    private val sync = Runnable { applyWanted() }

    /** Something moves or is about to: ask for the fast rate. Any thread. */
    fun active() {
        if (wanted.compareAndSet(false, true)) onMain()
    }

    /** Nothing moves any more: drop the request. Any thread. */
    fun idle() {
        if (wanted.compareAndSet(true, false)) onMain()
    }

    /** The map surface, once created; its frame rate follows the vote. Main thread. */
    fun attach(surface: Surface) {
        this.surface = surface
        if (applied) setSurfaceRate(surface, true)
    }

    /** The surface is going away. Main thread. */
    fun detach() {
        surface = null
    }

    /** Drops both hints for good (the map is gone). Main thread. */
    fun close() {
        wanted.set(false)
        applyWanted()
        closed = true
        main.removeCallbacks(sync)
    }

    private fun onMain() {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            applyWanted()
        } else {
            main.post(sync)
        }
    }

    /** Main thread. Reads the latest wanted state, so out-of-order posts settle right. */
    private fun applyWanted() {
        val fast = wanted.get()
        if (closed || fast == applied) return
        applied = fast
        if (fast) fastMode = displayOf(activity)?.let { fastestMode(it) }
        val window = activity.window
        val id = if (fast) fastMode?.modeId ?: 0 else 0
        if (window.attributes.preferredDisplayModeId != id) {
            window.attributes = window.attributes.also { it.preferredDisplayModeId = id }
        }
        surface?.let { setSurfaceRate(it, fast) }
    }

    /**
     * The surface hint. The two-argument `setFrameRate` is used on purpose: on API 31+ it is
     * the same as passing `CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS`, so the display never blanks to
     * switch modes. The S23 switches between its rates seamlessly, so the hint still works.
     * Rate 0 clears the request (`clearFrameRate()` on API 34+ does the same).
     */
    private fun setSurfaceRate(surface: Surface, fast: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || !surface.isValid) return
        val rate = fastMode?.refreshRate ?: 0f
        if (fast && rate > 0f) {
            surface.setFrameRate(rate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            surface.clearFrameRate()
        } else {
            surface.setFrameRate(0f, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
        }
    }

    private companion object {
        fun displayOf(activity: Activity): Display? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                activity.display
            } else {
                @Suppress("DEPRECATION")
                activity.windowManager.defaultDisplay
            }

        fun fastestMode(display: Display): Display.Mode? {
            val current = display.mode
            return display.supportedModes
                .filter { it.physicalWidth == current.physicalWidth && it.physicalHeight == current.physicalHeight }
                .maxByOrNull { it.refreshRate }
        }
    }
}
