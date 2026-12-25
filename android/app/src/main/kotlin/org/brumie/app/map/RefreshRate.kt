// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.app.Activity
import android.os.Build
import android.view.Display
import android.view.Surface

/**
 * Asks for the display's highest refresh rate (120 Hz on the S23). Samsung's adaptive mode
 * otherwise keeps the app at 60 Hz.
 *
 * Two hints: the window's preferred display mode ([apply]) and the map surface's frame rate
 * ([applyTo]). Neither makes the GPU draw: frames are still drawn only while something moves.
 */
object RefreshRate {
    /** Prefers the mode with the highest refresh rate at the current resolution. Main thread. */
    fun apply(activity: Activity) {
        val display = displayOf(activity) ?: return
        val mode = fastestMode(display) ?: return
        val window = activity.window
        if (window.attributes.preferredDisplayModeId == mode.modeId) return
        window.attributes = window.attributes.also { it.preferredDisplayModeId = mode.modeId }
    }

    /** The highest refresh rate at the current resolution, in Hz, or 0 if unknown. */
    fun highest(activity: Activity): Float =
        displayOf(activity)?.let { fastestMode(it)?.refreshRate } ?: 0f

    /**
     * Tells the compositor the map surface wants [rate] Hz (API 30+; no-op below or for 0).
     *
     * The two-argument `setFrameRate` is used on purpose: on API 31+ it is the same as passing
     * `CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS`, so the display never blanks to switch modes. The
     * S23 switches between 60 and 120 Hz seamlessly, so the hint still takes effect there.
     */
    fun applyTo(surface: Surface, rate: Float) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || rate <= 0f || !surface.isValid) return
        surface.setFrameRate(rate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
    }

    private fun displayOf(activity: Activity): Display? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            activity.display
        } else {
            @Suppress("DEPRECATION")
            activity.windowManager.defaultDisplay
        }

    private fun fastestMode(display: Display): Display.Mode? {
        val current = display.mode
        return display.supportedModes
            .filter { it.physicalWidth == current.physicalWidth && it.physicalHeight == current.physicalHeight }
            .maxByOrNull { it.refreshRate }
    }
}
