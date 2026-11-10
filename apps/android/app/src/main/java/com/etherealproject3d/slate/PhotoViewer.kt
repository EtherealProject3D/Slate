package com.etherealproject3d.slate

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt

private const val MAX_ZOOM = 10f
private val ZOOM_PRESETS = listOf(1f, 2f, 3f, 4f)

@Composable
internal fun PhotoViewer(
    photo: DecodedPhoto,
    index: Int,
    count: Int,
    busy: Boolean,
    modifier: Modifier,
    onBack: () -> Unit,
    onBrowse: (Int) -> Unit,
) {
    val image = remember(photo) { photo.bitmap.asImageBitmap() }
    var viewport by remember { mutableStateOf(IntSize.Zero) }
    var zoom by remember { mutableStateOf<Float?>(null) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    val browse by rememberUpdatedState(onBrowse)
    val fit = minOf(viewport.width.toFloat() / photo.width, viewport.height.toFloat() / photo.height)
    val scale = zoom ?: fit
    val atFit = zoom == null

    fun transform(next: Float?, anchor: Offset, movement: Offset = Offset.Zero) {
        if (fit <= 0f) return
        val previous = zoom ?: fit
        val target = next ?: fit
        val center = Offset(viewport.width / 2f, viewport.height / 2f)
        val relativeAnchor = anchor - center
        val shifted = relativeAnchor + (offset - relativeAnchor) * (target / previous) + movement
        val horizontal = ((photo.width * target - viewport.width) / 2f).coerceAtLeast(0f)
        val vertical = ((photo.height * target - viewport.height) / 2f).coerceAtLeast(0f)
        offset = Offset(shifted.x.coerceIn(-horizontal, horizontal), shifted.y.coerceIn(-vertical, vertical))
        zoom = next
    }

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedButton(onClick = onBack, enabled = !busy) { Text("Back to photos") }
        Canvas(
            Modifier.fillMaxWidth().weight(1f)
                .clipToBounds()
                .background(MaterialTheme.colorScheme.background)
                .onSizeChanged { size ->
                    if (size != viewport) {
                        viewport = size
                        zoom = null
                        offset = Offset.Zero
                    }
                }
                .semantics { contentDescription = "Photo ${index + 1} of $count" }
                .pointerInput(fit, busy) {
                    if (busy || fit <= 0f) return@pointerInput
                    detectTapGestures(onDoubleTap = { anchor ->
                        val current = zoom
                        val first = if (fit < 1f) 0 else 1
                        val next = ZOOM_PRESETS.drop(first).firstOrNull { current == null || it > current + 0.001f }
                        transform(next, anchor)
                    })
                }
                .pointerInput(fit, busy) {
                    if (busy || fit <= 0f) return@pointerInput
                    val swipeDistance = 64.dp.toPx()
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        val startedAtFit = zoom == null
                        var multiple = false
                        var dragging = false
                        var travel = Offset.Zero
                        do {
                            val event = awaitPointerEvent()
                            val movement = event.calculatePan()
                            val pointers = event.changes.count { it.pressed }
                            multiple = multiple || pointers > 1
                            if (pointers > 1) {
                                val anchor = event.calculateCentroid(useCurrent = false)
                                if (anchor != Offset.Unspecified) {
                                    val current = zoom ?: fit
                                    val target = (current * event.calculateZoom()).coerceIn(fit, maxOf(fit, MAX_ZOOM))
                                    if (target != current || movement != Offset.Zero) {
                                        transform(target.takeIf { it > fit + 0.0001f }, anchor, movement)
                                        event.changes.forEach { if (it.pressed) it.consume() }
                                    }
                                }
                            } else if (pointers == 1 && multiple) {
                                if (zoom != null && movement != Offset.Zero) {
                                    transform(zoom, down.position, movement)
                                    event.changes.forEach { if (it.pressed) it.consume() }
                                }
                            } else if (pointers == 1) {
                                travel += movement
                                if (dragging || travel.getDistance() > viewConfiguration.touchSlop) {
                                    val pan = if (dragging) movement else travel
                                    dragging = true
                                    if (zoom != null) transform(zoom, down.position, pan)
                                    event.changes.forEach { if (it.pressed) it.consume() }
                                }
                            }
                        } while (event.changes.any { it.pressed })
                        if (startedAtFit && !multiple && abs(travel.x) >= swipeDistance && abs(travel.x) > abs(travel.y)) {
                            browse(if (travel.x < 0f) 1 else -1)
                        }
                    }
                },
        ) {
            if (scale <= 0f) return@Canvas
            val width = (photo.width * scale).roundToInt().coerceAtLeast(1)
            val height = (photo.height * scale).roundToInt().coerceAtLeast(1)
            drawImage(
                image,
                dstOffset = IntOffset(((size.width - width) / 2f + offset.x).roundToInt(),
                    ((size.height - height) / 2f + offset.y).roundToInt()),
                dstSize = IntSize(width, height),
                filterQuality = FilterQuality.Medium,
            )
        }
        val percent = (scale * 100).roundToInt()
        Text("${index + 1} of $count  ·  ${photo.width} × ${photo.height} px  ·  ${if (atFit) "Fit ($percent%)" else "$percent%"}",
            style = MaterialTheme.typography.bodyMedium)
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically) {
            OutlinedButton(onClick = { onBrowse(-1) }, enabled = !busy && index > 0) { Text("Previous") }
            OutlinedButton(onClick = { zoom = null; offset = Offset.Zero }, enabled = !atFit && !busy) { Text("Fit") }
            OutlinedButton(onClick = { onBrowse(1) }, enabled = !busy && index + 1 < count) { Text("Next") }
        }
    }
}
