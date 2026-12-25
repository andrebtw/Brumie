// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.pack

import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import org.brumie.ffi.PackOpenException

/**
 * The first bytes of every Brumie pack. Must match `MAGIC` in
 * `crates/core/src/pack/mod.rs`, the one the Rust side checks.
 */
internal val PACK_MAGIC: ByteArray = "BRUMPACK".toByteArray(Charsets.US_ASCII)

/** Whether `header`, the first bytes of a file, starts with [PACK_MAGIC]. */
internal fun hasPackMagic(header: ByteArray): Boolean =
    header.size >= PACK_MAGIC.size && PACK_MAGIC.indices.all { header[it] == PACK_MAGIC[it] }

/** Reads up to `n` bytes, fewer only at the end of the stream. */
private fun InputStream.readUpTo(n: Int): ByteArray {
    val buffer = ByteArray(n)
    var filled = 0
    while (filled < n) {
        val got = read(buffer, filled, n - filled)
        if (got < 0) break
        filled += got
    }
    return buffer.copyOf(filled)
}

/**
 * Keeps one verified map pack in private storage.
 *
 * `open` verifies and opens a file (the real one calls Rust). A new pack is
 * copied to `incoming.tmp`, verified, and only then renamed over
 * `current.brumiepack`: a rejected file never replaces a good pack. A file
 * that does not start with [PACK_MAGIC] is rejected as
 * [PackOpenException.NotAPack] before anything is copied.
 * Both methods block; call them off the main thread.
 */
class PackStore<T>(private val dir: File, private val open: (File) -> T) {
    private val current get() = File(dir, CURRENT)
    private val incoming get() = File(dir, INCOMING)

    /** Opens the stored pack, or null if there is none or it no longer verifies. Deletes nothing. */
    fun current(): T? {
        val file = current
        if (!file.isFile) return null
        return try {
            open(file)
        } catch (_: Exception) {
            null
        }
    }

    /** Copies, verifies and installs a pack. On failure the old pack is untouched and the error is rethrown. */
    fun install(input: InputStream, onProgress: (Long) -> Unit): T {
        // Reject a wrong file after a few bytes instead of copying all of it.
        val header = input.readUpTo(PACK_MAGIC.size)
        if (!hasPackMagic(header)) throw PackOpenException.NotAPack()
        dir.mkdirs()
        val tmp = incoming
        try {
            var copied = header.size.toLong()
            tmp.outputStream().use { out ->
                out.write(header)
                val buffer = ByteArray(BUFFER_SIZE)
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    out.write(buffer, 0, n)
                    copied += n
                    onProgress(copied)
                }
            }
            val opened = open(tmp)
            Files.move(tmp.toPath(), current.toPath(), StandardCopyOption.REPLACE_EXISTING)
            return opened
        } catch (e: Throwable) {
            tmp.delete()
            throw e
        }
    }

    private companion object {
        const val CURRENT = "current.brumiepack"
        const val INCOMING = "incoming.tmp"
        const val BUFFER_SIZE = 64 * 1024
    }
}
