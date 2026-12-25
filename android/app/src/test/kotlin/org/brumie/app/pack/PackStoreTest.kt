// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.pack

import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.nio.file.Files
import org.brumie.ffi.PackOpenException
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test

class PackStoreTest {
    private lateinit var dir: File

    /** A fake "pack": its content as a string; files starting with 0x00 are rejected. */
    private val store by lazy {
        PackStore(dir) { f ->
            val bytes = f.readBytes()
            if (bytes.isEmpty() || bytes[0] == 0.toByte()) throw IOException("rejected")
            String(bytes)
        }
    }

    @Before fun setUp() {
        dir = Files.createTempDirectory("packstore").toFile()
    }

    @After fun tearDown() {
        dir.deleteRecursively()
    }

    private fun stream(s: String) = ByteArrayInputStream(s.toByteArray())

    @Test fun install_then_current_returns_pack() {
        assertNull(store.current())
        val progress = mutableListOf<Long>()
        assertEquals("good", store.install(stream("good"), { progress += it }))
        assertEquals(listOf(4L), progress)
        assertEquals("good", store.current())
    }

    @Test fun failed_install_keeps_current() {
        store.install(stream("first"), {})
        try {
            store.install(ByteArrayInputStream(byteArrayOf(0, 1, 2)), {})
            fail("expected a rejection")
        } catch (_: IOException) {
        }
        assertEquals("first", store.current())
        assertFalse(File(dir, "incoming.tmp").exists())
    }

    @Test fun corrupt_current_returns_null() {
        store.install(stream("first"), {})
        File(dir, "current.brumiepack").writeBytes(ByteArray(16))
        assertNull(store.current())
        assertTrue(File(dir, "current.brumiepack").exists())
    }

    @Test fun every_error_has_a_message() {
        val all = listOf(
            PackOpenException.Io(),
            PackOpenException.NotAPack(),
            PackOpenException.UntrustedKey(),
            PackOpenException.Tampered(),
            PackOpenException.Corrupt(),
        )
        val ids = all.map { it.messageRes() }
        assertEquals(all.size, ids.toSet().size)
        ids.forEach { assertNotNull(it) }
    }
}
