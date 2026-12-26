package com.etherealproject3d.slate

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

internal data class GalleryCell(val index: Int, val left: Int, val top: Int, val width: Int, val height: Int) {
    val right get() = left + width
    val bottom get() = top + height
    fun contains(x: Float, y: Float) = x >= left && x < right && y >= top && y < bottom
}

internal data class GalleryDrop(val cell: GalleryCell, val after: Boolean) {
    val slot get() = cell.index + if (after) 1 else 0
    // The native order command uses the original ID of the following item, or "" to append.
    fun before(ids: List<String>, source: String): String? {
        val original = ids.indexOf(source)
        if (original == -1 || slot !in 0..ids.size || slot == original || slot == original + 1) return null
        return ids.getOrNull(slot).orEmpty()
    }
}

internal fun galleryDrop(
    cells: List<GalleryCell>, x: Float, y: Float, list: Boolean, rtl: Boolean,
): GalleryDrop? {
    // Resolve vertical gaps to the nearest row first so that the unoccupied end
    // of a partial final row always appends, even on a wide tablet.
    val last = cells.maxByOrNull { it.index } ?: return null
    if (y >= last.bottom) return GalleryDrop(last, after = true)
    val cell = cells.minWithOrNull(compareBy<GalleryCell> {
        maxOf(it.top - y, y - it.bottom, 0f)
    }.thenBy { maxOf(it.left - x, x - it.right, 0f) }) ?: return null
    val after = when {
        list -> y >= cell.top + cell.height / 2f
        else -> (x >= cell.left + cell.width / 2f) != rtl
    }
    return GalleryDrop(cell, after)
}

private data class Dragging(val source: String, val pointer: Offset)
private fun LazyGridLayoutInfo.cells() = visibleItemsInfo.map {
    GalleryCell(it.index, it.offset.x, it.offset.y, it.size.width, it.size.height)
}

@Composable
internal fun ColumnScope.GalleryGrid(
    ids: List<String>,
    list: Boolean,
    tileSize: Float,
    reorder: Boolean,
    preload: Boolean,
    previews: GalleryPreviews,
    onSource: (String?) -> Unit,
    onMove: (String, String) -> Unit,
    preview: @Composable (String) -> Unit,
    content: LazyGridScope.() -> Unit,
) {
    val grid = rememberLazyGridState()
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val latestMove by rememberUpdatedState(onMove)
    val latestSource by rememberUpdatedState(onSource)
    var dragging by remember(reorder, list, ids) { mutableStateOf<Dragging?>(null) }
    val active = dragging
    val canWarm = preload && active == null && !grid.isScrollInProgress
    DisposableEffect(canWarm, previews) {
        previews.allowPreloading(canWarm)
        onDispose { previews.allowPreloading(false) }
    }
    DisposableEffect(reorder, list, ids) {
        onDispose { latestSource(null) }
    }

    val pointer = if (!reorder) Modifier else Modifier.pointerInput(ids, list, rtl) {
        detectDragGesturesAfterLongPress(
            onDragStart = { point ->
                val cell = grid.layoutInfo.cells().firstOrNull { it.contains(point.x, point.y) }
                val source = cell?.let { ids.getOrNull(it.index) }
                latestSource(source)
                dragging = source?.let { Dragging(it, point) }
            },
            onDrag = { change, _ ->
                change.consume()
                dragging = dragging?.copy(pointer = change.position)
            },
            onDragEnd = {
                val drag = dragging
                dragging = null
                latestSource(null)
                if (drag != null) {
                    val point = drag.pointer
                    val viewport = grid.layoutInfo.viewportSize
                    if (point.x >= 0 && point.x < viewport.width && point.y >= 0 && point.y < viewport.height) {
                        val drop = galleryDrop(grid.layoutInfo.cells(), point.x, point.y, list, rtl)
                        drop?.before(ids, drag.source)?.let { before -> latestMove(drag.source, before) }
                    }
                }
            },
            onDragCancel = { dragging = null; latestSource(null) },
        )
    }
    Box(Modifier.fillMaxWidth().weight(1f).then(pointer)) {
        LazyVerticalGrid(
            state = grid, columns = if (list) GridCells.Fixed(1) else GridCells.Adaptive(tileSize.dp),
            modifier = Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp), content = content,
        )
        if (active != null) {
            val density = LocalDensity.current
            val viewport = grid.layoutInfo.viewportSize
            val point = active.pointer
            val inside = point.x >= 0 && point.x < viewport.width && point.y >= 0 && point.y < viewport.height
            val edge = with(density) { 48.dp.toPx() }.coerceAtMost(viewport.height / 4f)
            val direction = when {
                !inside -> 0
                point.y < edge -> -1
                point.y >= viewport.height - edge -> 1
                else -> 0
            }
            // Keep scrolling even if the finger stops moving at the edge.
            LaunchedEffect(active.source, direction) {
                if (direction != 0) {
                    val distance = with(density) { 9.dp.toPx() } * direction
                    delay(160)
                    while (grid.scrollBy(distance) != 0f) delay(24)
                }
            }
            val target = if (inside) galleryDrop(grid.layoutInfo.cells(), point.x, point.y, list, rtl) else null
            val accent = MaterialTheme.colorScheme.primary
            val side = with(density) { 92.dp.roundToPx() }
            val gap = with(density) { 24.dp.roundToPx() }
            Surface(
                Modifier.absoluteOffset {
                    val top = point.y.roundToInt() - side - gap
                    IntOffset(
                        (point.x.roundToInt() - side / 2).coerceIn(0, (viewport.width - side).coerceAtLeast(0)),
                        (if (top < 0) point.y.roundToInt() + gap else top).coerceIn(0, (viewport.height - side).coerceAtLeast(0)),
                    )
                }.size(92.dp),
                shape = RoundedCornerShape(12.dp), color = accent, shadowElevation = 8.dp,
            ) {
                Box(Modifier.fillMaxSize().padding(3.dp), contentAlignment = Alignment.Center) { preview(active.source) }
            }
            if (target != null) Canvas(Modifier.fillMaxSize()) {
                val cell = target.cell
                val gutter = 5.dp.toPx()
                val margin = 2.dp.toPx()
                val start: Offset
                val end: Offset
                if (list) {
                    val y = (if (target.after) cell.bottom + gutter else cell.top - gutter).coerceIn(margin, (size.height - margin).coerceAtLeast(margin))
                    start = Offset(cell.left.toFloat(), y)
                    end = Offset(cell.right.toFloat(), y)
                } else {
                    val x = (if (target.after != rtl) cell.right + gutter else cell.left - gutter).coerceIn(margin, (size.width - margin).coerceAtLeast(margin))
                    start = Offset(x, cell.top.toFloat())
                    end = Offset(x, cell.bottom.toFloat())
                }
                drawLine(accent, start, end, strokeWidth = 4.dp.toPx(), cap = StrokeCap.Round)
            }
        }
    }
}
