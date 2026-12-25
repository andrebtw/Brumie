// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.os.SystemClock
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.brumie.app.map.MapDebug
import org.brumie.app.pack.PackStore
import org.brumie.ffi.openPack
import org.junit.Assert.assertSame
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/** The map draws, survives going to the background (surface destroyed) and draws again. */
@RunWith(AndroidJUnit4::class)
class MapLifecycleTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @Before
    fun installFixture() {
        val app = instrumentation.targetContext
        // Where BrumieApp keeps its pack.
        val store = PackStore(File(app.filesDir, "packs")) { f -> openPack(f.path) }
        instrumentation.context.assets.open("clermont.brumiepack").use { input ->
            store.install(input) {}.close()
        }
    }

    @Test
    fun map_survives_background_and_resume() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            val map = waitFor("first frame", 15_000) {
                MapDebug.current?.takeIf { it.framesRendered() > 0uL }
            }
            scenario.moveToState(Lifecycle.State.CREATED)
            val stopped = map.framesRendered()
            scenario.moveToState(Lifecycle.State.RESUMED)
            waitFor("a frame after resume", 2_000) { (map.framesRendered() > stopped).takeIf { it } }
            assertSame("the same map after resume", map, MapDebug.current)
        }
    }

    private fun <T : Any> waitFor(what: String, timeoutMs: Long, probe: () -> T?): T {
        val end = SystemClock.uptimeMillis() + timeoutMs
        while (SystemClock.uptimeMillis() < end) {
            probe()?.let { return it }
            SystemClock.sleep(20)
        }
        return probe() ?: throw AssertionError("timed out waiting for $what")
    }
}
