// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import java.io.File
import java.util.Locale
import org.brumie.app.R
import org.brumie.app.nav.TextLine

/** A strings file as the app reads it, for tests of whole texts. Unit tests run from the module directory. */
internal class Strings(directory: String, private val locale: Locale) {
    private val byName = Regex("""<string name="(\w+)"[^>]*>(.*?)</string>""")
        .findAll(File("src/main/res/$directory/strings.xml").readText())
        .associate { it.groupValues[1] to it.groupValues[2] }

    private val names = R.string::class.java.fields.associate { it.getInt(null) to it.name }

    val keys: Set<String> get() = byName.keys

    fun get(name: String): String = byName.getValue(name)

    /** A string both files share (`translatable="false"`) is only in the default one. */
    fun text(line: TextLine): String = line.text { id, args ->
        val name = names.getValue(id)
        String.format(locale, byName[name] ?: en.get(name), *args)
    }

    companion object {
        val en: Strings by lazy { Strings("values", Locale.ENGLISH) }
        val fr: Strings by lazy { Strings("values-fr", Locale.FRENCH) }
    }
}
