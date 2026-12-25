// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.brumie.ffi.PackOpenException
import org.brumie.ffi.Signature
import org.brumie.ffi.openPack
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith

/** Opens packs through the UniFFI bindings on a real device. */
@RunWith(AndroidJUnit4::class)
class FfiPackTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val cacheDir: File = instrumentation.targetContext.cacheDir

    @Test
    fun opensFixture() {
        val file = File(cacheDir, "clermont.brumiepack")
        // The test APK's own assets hold the fixture, not the app's.
        instrumentation.context.assets.open("clermont.brumiepack").use { input ->
            file.outputStream().use { input.copyTo(it) }
        }
        val info = openPack(file.path).use { it.info() }
        assertEquals("clermont", info.packId)
        assertEquals(Signature.DEVELOPMENT, info.signature)
    }

    @Test
    fun rejectsGarbage() {
        val file = File(cacheDir, "garbage.brumiepack")
        file.writeBytes(ByteArray(1024))
        assertThrows(PackOpenException.NotAPack::class.java) { openPack(file.path) }
    }
}
