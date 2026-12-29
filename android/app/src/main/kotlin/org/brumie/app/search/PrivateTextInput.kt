// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import android.view.inputmethod.EditorInfo
import androidx.compose.runtime.Composable
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentDataType
import androidx.compose.ui.platform.InterceptPlatformTextInput
import androidx.compose.ui.platform.PlatformTextInputInterceptor
import androidx.compose.ui.platform.PlatformTextInputMethodRequest
import androidx.compose.ui.semantics.contentDataType
import androidx.compose.ui.semantics.semantics

/** Adds the flag after the field has filled in its own options. One instance: a new one would
 * restart the keyboard's session. */
@OptIn(ExperimentalComposeUiApi::class)
private val NoLearning = PlatformTextInputInterceptor { request, nextHandler ->
    nextHandler.startInputMethod(
        PlatformTextInputMethodRequest { info ->
            request.createInputConnection(info).also {
                info.imeOptions = info.imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            }
        },
    )
}

/**
 * Asks the keyboard to learn nothing from the text fields in [content] ("incognito" typing).
 * Compose has no option for it: its `privateImeOptions` is a string for one given keyboard.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun PrivateTextInput(content: @Composable () -> Unit) =
    InterceptPlatformTextInput(NoLearning, content)

/** This field is never announced to an autofill service. */
internal fun Modifier.noAutofill(): Modifier = semantics { contentDataType = ContentDataType.None }
