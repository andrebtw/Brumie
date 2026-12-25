// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.view.Surface

/** The hand-written JNI entry point of `libbrumie_ffi.so` (UniFFI can't pass a [Surface]). */
object NativeWindows {
    init {
        System.loadLibrary("brumie_ffi")
    }

    /**
     * Acquires the native window of [surface] and returns its id for `MapView.attachSurface`,
     * or 0 on failure. Each id can be attached once.
     */
    external fun acquire(surface: Surface): Long
}
