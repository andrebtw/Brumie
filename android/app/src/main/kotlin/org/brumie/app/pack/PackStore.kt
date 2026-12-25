// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.pack

import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/**
 * Keeps one verified map pack in private storage.
 *
 * `open` verifies and opens a file (the real one calls Rust). A new pack is
 * copied to `incoming.tmp`, verified, and only then renamed over
 * `current.brumiepack`: a rejected file never replaces a good pack.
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
        dir.mkdirs()
        val tmp = incoming
        try {
            var copied = 0L
            tmp.outputStream().use { out ->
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
