// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.pack

import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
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

    /**
     * A fake "pack": the magic, then its content as a string. Content starting
     * with 0x00 is rejected by `open`.
     */
    private val store by lazy {
        PackStore(dir) { f ->
            val bytes = f.readBytes().drop(PACK_MAGIC.size)
            if (bytes.isEmpty() || bytes[0] == 0.toByte()) throw IOException("rejected")
            String(bytes.toByteArray())
        }
    }

    @Before fun setUp() {
        dir = Files.createTempDirectory("packstore").toFile()
    }

    @After fun tearDown() {
        dir.deleteRecursively()
    }

    private fun stream(s: String) = stream(s.toByteArray())

    private fun stream(content: ByteArray) = ByteArrayInputStream(PACK_MAGIC + content)

    /** Counts the bytes read through it. */
    private class CountingStream(private val inner: InputStream) : InputStream() {
        var count = 0L
        override fun read(): Int = inner.read().also { if (it >= 0) count++ }
        override fun read(b: ByteArray, off: Int, len: Int): Int =
            inner.read(b, off, len).also { if (it > 0) count += it }
    }

    @Test fun install_then_current_returns_pack() {
        assertNull(store.current())
        val progress = mutableListOf<Long>()
        assertEquals("good", store.install(stream("good"), { progress += it }))
        assertEquals(listOf(PACK_MAGIC.size + 4L), progress)
        assertEquals("good", store.current())
    }

    @Test fun failed_install_keeps_current() {
        store.install(stream("first"), {})
        try {
            store.install(stream(byteArrayOf(0, 1, 2)), {})
            fail("expected a rejection")
        } catch (_: IOException) {
        }
        assertEquals("first", store.current())
        assertFalse(File(dir, "incoming.tmp").exists())
    }

    @Test fun non_pack_is_rejected_after_a_few_bytes() {
        store.install(stream("first"), {})
        val total = 1 shl 20
        val input = CountingStream(ByteArrayInputStream(ByteArray(total) { 'x'.code.toByte() }))
        try {
            store.install(input, { fail("nothing may be copied") })
            fail("expected a rejection")
        } catch (_: PackOpenException.NotAPack) {
        }
        assertTrue("read ${input.count} bytes", input.count <= PACK_MAGIC.size)
        assertEquals("first", store.current())
        assertFalse(File(dir, "incoming.tmp").exists())
    }

    @Test fun short_file_is_not_a_pack() {
        try {
            store.install(ByteArrayInputStream(PACK_MAGIC.copyOf(3)), {})
            fail("expected a rejection")
        } catch (_: PackOpenException.NotAPack) {
        }
        assertNull(store.current())
    }

    @Test fun magic_check() {
        assertTrue(hasPackMagic(PACK_MAGIC))
        assertTrue(hasPackMagic(PACK_MAGIC + byteArrayOf(1, 0)))
        assertFalse(hasPackMagic(PACK_MAGIC.copyOf(7)))
        assertFalse(hasPackMagic("BRUMPACX".toByteArray()))
        assertFalse(hasPackMagic(ByteArray(0)))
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
