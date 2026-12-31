// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.search

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import org.brumie.app.R
import org.brumie.app.drive.driveColors
import org.brumie.app.drive.driveText
import org.brumie.app.drive.resolve
import org.brumie.app.nav.NavSession
import org.brumie.app.nav.formatDistance
import org.brumie.app.place.IconStyle
import org.brumie.app.place.categoryAll
import org.brumie.app.place.hitRowLine
import org.brumie.app.place.hitTitle
import org.brumie.app.place.style
import org.brumie.app.ui.NavViolet
import org.brumie.app.ui.SearchGlyph
import org.brumie.app.ui.mutedText
import org.brumie.ffi.GeoPoint
import org.brumie.ffi.PlaceIcon
import org.brumie.ffi.SearchAnswer
import org.brumie.ffi.SearchHit

/** Rows above the category's. */
private const val ROWS_BEFORE_CATEGORY = 3

internal sealed interface SearchRow {
    class Hit(val hit: SearchHit) : SearchRow

    /** Shows all places of category [id] on the map. */
    class Category(val id: UShort, @param:StringRes val title: Int, val icon: PlaceIcon) : SearchRow
}

/** The hits, and the category the query names as fourth row, or last below fewer hits. */
internal fun searchRows(answer: SearchAnswer): List<SearchRow> {
    val rows = answer.hits.map { SearchRow.Hit(it) }
    val id = answer.category ?: return rows
    val title = categoryAll(id) ?: return rows
    // The pack tells the icon only with a place.
    val icon = answer.hits.firstOrNull { it.category == id }?.icon ?: PlaceIcon.OTHER
    val at = minOf(ROWS_BEFORE_CATEGORY, rows.size)
    return rows.take(at) + SearchRow.Category(id, title, icon) + rows.drop(at)
}

/** One search, from opening it to leaving it. In memory only, never saved or logged. */
internal class SearchState(
    /** The map's center when the search was opened: the reference without a position. */
    val center: GeoPoint,
) {
    var text by mutableStateOf(TextFieldValue())

    var rows by mutableStateOf(emptyList<SearchRow>())
        private set

    val list = LazyListState()

    private var answered by mutableStateOf<String?>(null)

    /** What to say in place of [shown], the rows on screen; null: nothing. */
    @StringRes
    fun emptyLine(shown: List<SearchRow>): Int? =
        when {
            shown.isNotEmpty() || answered.isNullOrBlank() -> null
            rows.isEmpty() -> R.string.search_nothing
            // Only a category, where none is offered.
            else -> R.string.search_no_category
        }

    /** [rows] are those of [query]: coming back from a place finds the list as it was. */
    fun isAnswered(query: String): Boolean = query == answered

    /** Shows what [query] found, from the top. */
    fun answer(query: String, answer: SearchAnswer) {
        answered = query
        rows = searchRows(answer)
        list.requestScrollToItem(0)
    }
}

/** A row above the results, whatever the query. [note]: why a tap on it did nothing. */
internal class FirstRow(
    @param:StringRes val title: Int,
    @param:DrawableRes val icon: Int,
    val tag: String,
    @param:StringRes val note: Int? = null,
    val onClick: () -> Unit,
)

/**
 * The search field, then the [first] rows and its results, over the whole map. [onCategory] gets
 * a category's id and its places; null: categories are not offered.
 */
@Composable
internal fun SearchScreen(
    search: SearchState,
    session: NavSession,
    onHit: (SearchHit) -> Unit,
    onCategory: ((UShort, List<SearchHit>) -> Unit)?,
    first: List<FirstRow> = emptyList(),
) {
    val colors = driveColors(isSystemInDarkTheme())
    val scope = rememberCoroutineScope()
    val focus = remember { FocusRequester() }
    val message = remember(session) { session.searchMessage }
    LaunchedEffect(search, session) {
        if (message != null) return@LaunchedEffect
        // Back from a place: the cursor goes after the text, to type on.
        search.text = search.text.copy(selection = TextRange(search.text.text.length))
        focus.requestFocus()
        snapshotFlow { search.text.text }.collectLatest {
            if (!search.isAnswered(it)) search.answer(it, session.search(it, search.center))
        }
    }
    Surface(Modifier.fillMaxSize(), color = colors.panel, contentColor = colors.text) {
        Column(Modifier.safeDrawingPadding()) {
            SearchField(search, Modifier.focusRequester(focus))
            val rows = if (onCategory != null) search.rows else search.rows.filterIsInstance<SearchRow.Hit>()
            val line = message ?: search.emptyLine(rows)
            LazyColumn(Modifier.fillMaxSize(), state = search.list) {
                items(first) { row ->
                    val style = IconStyle(row.icon, NavViolet)
                    ResultRow(style, stringResource(row.title), line = null, distance = null, row.tag, row.onClick)
                    row.note?.let {
                        Text(
                            stringResource(it),
                            Modifier.padding(start = 18.dp, end = 18.dp, bottom = 12.dp),
                            color = mutedText(isSystemInDarkTheme()),
                            style = driveText(16.5.sp),
                        )
                    }
                    HorizontalDivider(Modifier.padding(horizontal = 18.dp), color = colors.badge)
                }
                items(rows) { row ->
                    when (row) {
                        is SearchRow.Hit -> HitRow(row.hit) { onHit(row.hit) }
                        is SearchRow.Category -> ResultRow(
                            row.icon.style(), stringResource(row.title), stringResource(R.string.search_category),
                            distance = null, "category_row",
                        ) {
                            // Leaving the search cancels this.
                            scope.launch { onCategory?.invoke(row.id, session.category(row.id, search.center)) }
                        }
                    }
                    HorizontalDivider(Modifier.padding(horizontal = 18.dp), color = colors.badge)
                }
                if (line != null) {
                    item {
                        Text(
                            stringResource(line),
                            Modifier.padding(18.dp).testTag("search_message"),
                            style = driveText(19.5.sp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SearchField(search: SearchState, modifier: Modifier) {
    val dark = isSystemInDarkTheme()
    val colors = driveColors(dark)
    PrivateTextInput {
        TextField(
            value = search.text,
            onValueChange = { search.text = it },
            modifier = modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 12.dp)
                .testTag("search_field")
                .noAutofill(),
            textStyle = driveText(19.5.sp),
            leadingIcon = { SearchGlyph(colors.accent) },
            placeholder = {
                Text(
                    stringResource(R.string.search_hint),
                    style = driveText(19.5.sp),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            singleLine = true,
            shape = RoundedCornerShape(21.dp),
            colors = TextFieldDefaults.colors(
                focusedTextColor = colors.text,
                unfocusedTextColor = colors.text,
                focusedPlaceholderColor = mutedText(dark),
                unfocusedPlaceholderColor = mutedText(dark),
                focusedContainerColor = colors.badge,
                unfocusedContainerColor = colors.badge,
                focusedIndicatorColor = Color.Transparent,
                unfocusedIndicatorColor = Color.Transparent,
                cursorColor = colors.accent,
            ),
        )
    }
}

@Composable
private fun HitRow(hit: SearchHit, onClick: () -> Unit) = ResultRow(
    hit.icon.style(),
    hitTitle(hit).resolve(),
    hitRowLine(hit)?.resolve(),
    formatDistance(hit.distanceM, LocalConfiguration.current.locales[0]),
    "search_row",
    onClick,
)

/** Icon disc, title and second line, distance. Long names are cut, the distance never is. */
@Composable
private fun ResultRow(
    icon: IconStyle,
    title: String,
    line: String?,
    distance: String?,
    tag: String,
    onClick: () -> Unit,
) {
    val muted = mutedText(isSystemInDarkTheme())
    Row(
        Modifier
            .fillMaxWidth()
            .testTag(tag)
            .clickable(onClick = onClick)
            .heightIn(min = 60.dp)
            .padding(horizontal = 18.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(15.dp),
    ) {
        IconDisc(icon)
        Column(Modifier.weight(1f)) {
            Text(title, style = driveText(19.5.sp), maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (line != null) {
                Text(
                    line,
                    color = muted,
                    style = driveText(16.5.sp),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (distance != null) {
            Text(distance, color = muted, style = driveText(16.5.sp), maxLines = 1, softWrap = false)
        }
    }
}

/** The disc of a place, as on the map. */
@Composable
internal fun IconDisc(icon: PlaceIcon) = IconDisc(icon.style())

@Composable
private fun IconDisc(style: IconStyle) {
    Box(Modifier.size(39.dp).background(style.color, CircleShape), Alignment.Center) {
        style.icon?.let { Icon(painterResource(it), null, Modifier.size(25.dp), tint = Color.White) }
    }
}
