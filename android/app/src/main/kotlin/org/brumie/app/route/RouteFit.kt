// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.route

/**
 * When the camera goes to the routes: at the first look at a plan, and at later ones unless the
 * map was touched since. [wants] takes how often it was touched so far (`MapTaps.touches`).
 */
internal class RouteFit {
    private var plan: Any? = null
    private var touches = 0

    fun wants(plan: Any, touches: Int): Boolean {
        if (plan === this.plan && touches != this.touches) return false
        this.plan = plan
        this.touches = touches
        return true
    }
}
