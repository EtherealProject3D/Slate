package com.etherealproject3d.slate

import androidx.compose.animation.core.animate
import androidx.compose.animation.core.tween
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
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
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
    photoId: String,
    photo: DecodedPhoto,
    index: Int,
    count: Int,
    busy: Boolean,
    modifier: Modifier,
    previous: DecodedPhoto?,
    next: DecodedPhoto?,
    onBack: () -> Unit,
    onBrowse: (Int) -> Boolean,
    onActions: () -> Unit,
    fullscreen: Boolean,
    onFullscreen: () -> Unit,
    onRotate: (Boolean) -> Unit = {},
) {
    val image = remember(photo) { photo.bitmap.asImageBitmap() }
    var viewport by remember { mutableStateOf(IntSize.Zero) }
    var zoom by remember(photoId) { mutableStateOf<Float?>(null) }
    var offset by remember(photoId) { mutableStateOf(Offset.Zero) }
    var slide by remember(photoId) { mutableFloatStateOf(0f) }
    var settle by remember(photoId) { mutableStateOf<Int?>(null) }
    var waitingForPhoto by remember(photoId) { mutableStateOf(false) }
    val browse by rememberUpdatedState(onBrowse)
    val actions by rememberUpdatedState(onActions)
    val toggleFullscreen by rememberUpdatedState(onFullscreen)
    val currentFullscreen by rememberUpdatedState(fullscreen)
    val fit = minOf(viewport.width.toFloat() / photo.width, viewport.height.toFloat() / photo.height)
    val scale = zoom ?: fit
    val atFit = zoom == null

    LaunchedEffect(photoId, settle, viewport) {
        val direction = settle ?: return@LaunchedEffect
        val neighbor = if (direction < 0) previous else next
        val destination = if (direction != 0 && neighbor != null) -direction * viewport.width.toFloat() else 0f
        animate(slide, destination, animationSpec = tween(180)) { value, _ -> slide = value }
        if (direction != 0) {
            waitingForPhoto = browse(direction)
            if (!waitingForPhoto) slide = 0f
        }
        settle = null
    }
    LaunchedEffect(photoId, busy) {
        if (!busy && waitingForPhoto) {
            // A failed load leaves this viewer alive. A successful one changes its key.
            slide = 0f
            waitingForPhoto = false
        }
    }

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
        if (!fullscreen) Column(verticalArrangement=Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween) {
                OutlinedButton(onClick=onBack,enabled=!busy){Text("Back to photos")}
                OutlinedButton(onClick=onActions,enabled=!busy){Text("Actions")}
            }
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick={onRotate(false)},enabled=!busy,modifier=Modifier.weight(1f).heightIn(min=48.dp)){Text("↶ Rotate left")}
                OutlinedButton(onClick={onRotate(true)},enabled=!busy,modifier=Modifier.weight(1f).heightIn(min=48.dp)){Text("↷ Rotate right")}
            }
        }
        Canvas(
            Modifier.fillMaxWidth().weight(1f)
                .clipToBounds()
                .background(MaterialTheme.colorScheme.background)
                .onSizeChanged { size ->
                    if (size != viewport) {
                        viewport = size
                        slide = 0f
                        settle = null
                    }
                }
                .semantics { contentDescription = "Photo ${index + 1} of $count" }
                .pointerInput(photoId, fit, busy) {
                    if (busy || fit <= 0f) return@pointerInput
                    detectTapGestures(onTap = { if (settle == null) toggleFullscreen() },
                        onLongPress = { if (settle == null && !currentFullscreen) actions() }, onDoubleTap = { anchor ->
                        if (settle != null) return@detectTapGestures
                        val current = zoom
                        val first = if (fit < 1f) 0 else 1
                        val next = ZOOM_PRESETS.drop(first).firstOrNull { current == null || it > current + 0.001f }
                        transform(next, anchor)
                    })
                }
                .pointerInput(photoId, fit, busy, index, count) {
                    if (busy || fit <= 0f) return@pointerInput
                    val swipeDistance = 64.dp.toPx()
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        if (settle != null) return@awaitEachGesture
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
                                slide = 0f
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
                                    else if (startedAtFit && abs(travel.x) > abs(travel.y)) {
                                        val hasNeighbor = if (travel.x > 0f) index > 0 else index + 1 < count
                                        slide = (if (hasNeighbor) travel.x else travel.x / 4f)
                                            .coerceIn(-viewport.width.toFloat(), viewport.width.toFloat())
                                    }
                                    event.changes.forEach { if (it.pressed) it.consume() }
                                }
                            }
                        } while (event.changes.any { it.pressed })
                        if (slide != 0f) {
                            val direction = if (slide < 0f) 1 else -1
                            val canBrowse = index + direction in 0 until count
                            settle = if (!multiple && canBrowse && abs(slide) >= swipeDistance) direction else 0
                        }
                    }
                },
        ) {
            val drawScale = zoom ?: minOf(size.width / photo.width, size.height / photo.height)
            if (drawScale <= 0f) return@Canvas
            drawPhoto(photo, image, drawScale, offset + Offset(slide, 0f))
            val neighbor = if (slide > 0f) previous else if (slide < 0f) next else null
            if (neighbor != null) {
                val neighborFit = minOf(size.width / neighbor.width, size.height / neighbor.height)
                val x = slide + if (slide > 0f) -size.width else size.width
                drawPhoto(neighbor, neighbor.bitmap.asImageBitmap(), neighborFit, Offset(x, 0f))
            }
        }
        if (!fullscreen) {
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
}

private fun DrawScope.drawPhoto(photo: DecodedPhoto, image: androidx.compose.ui.graphics.ImageBitmap, scale: Float, offset: Offset) {
    val width = (photo.width * scale).roundToInt().coerceAtLeast(1)
    val height = (photo.height * scale).roundToInt().coerceAtLeast(1)
    drawImage(image,
        dstOffset = IntOffset(((size.width - width) / 2f + offset.x).roundToInt(),
            ((size.height - height) / 2f + offset.y).roundToInt()),
        dstSize = IntSize(width, height), filterQuality = FilterQuality.Medium)
}
