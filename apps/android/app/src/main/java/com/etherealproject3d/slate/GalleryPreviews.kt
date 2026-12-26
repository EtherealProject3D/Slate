package com.etherealproject3d.slate

import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import java.util.concurrent.atomic.AtomicBoolean

/**
 * One set of previews belongs to one unlocked vault. All bookkeeping and callbacks run
 * on the main thread. Only the vault worker touches cache files or decodes originals.
 * Limit decoded pixels on tablets. Offscreen entries still have an encrypted disk copy.
 */
internal class GalleryPreviews(
    private val enqueue: (Int, () -> Unit) -> Unit,
    private val native: (Int, String, ByteArray) -> ByteArray,
    private val retire: (DecodedPhoto) -> Unit,
) {
    data class Key(val id: String, val turns: Int)
    private class Job(val key: Key, val background: Boolean) {
        val cancelled = AtomicBoolean()
    }

    private val handler = Handler(Looper.getMainLooper())
    private val limit = (Runtime.getRuntime().maxMemory() / 8).coerceIn(8L shl 20, 64L shl 20)
    private val frames = LinkedHashMap<Key, DecodedPhoto>(32, 0.75f, true)
    private val visible = mutableMapOf<Key, MutableSet<(Bitmap?) -> Unit>>()
    private val jobs = mutableMapOf<Key, Job>()
    private val remaining = LinkedHashSet<Key>()
    private val warmed = mutableSetOf<Key>()
    private var vault = ""
    private var weight = 0L
    private var warming = false
    private var warmJob: Job? = null
    private val resume = Runnable { warming = true; warmNext() }

    fun update(identity: String, photos: List<String>, trash: List<String>, rotations: Map<String, Int>) {
        if (vault != identity) clear()
        vault = identity
        val current = (photos.asSequence() + trash.asSequence())
            .mapTo(LinkedHashSet()) { Key(it, rotations[it] ?: 0) }
        for (key in jobs.keys - current) cancel(key)
        for (key in frames.keys - current) remove(key)
        remaining.retainAll(current)
        warmed.retainAll(current)
        // Only a metadata refresh changes the preload inventory. Scrolling never
        // rebuilds the vault list or queues thousands of worker tasks.
        for (key in current) if (key !in warmed && key !in frames && key !in jobs) remaining.add(key)
        warmNext()
    }

    fun allowPreloading(allow: Boolean) {
        handler.removeCallbacks(resume)
        warming = false
        if (allow) handler.postDelayed(resume, 350L)
    }

    private fun warmNext() {
        if (!warming || warmJob != null) return
        while (remaining.isNotEmpty()) {
            val key = remaining.first()
            remaining.remove(key)
            if (key !in jobs && key !in frames) {
                start(key, background = true)
                return
            }
        }
    }

    fun observe(key: Key, callback: (Bitmap?) -> Unit): () -> Unit {
        visible.getOrPut(key) { mutableSetOf() }.add(callback)
        val hit = frames[key]
        if (hit != null) {
            callback(hit.bitmap)
        } else {
            remaining.remove(key)
            if (key !in jobs) start(key, background = false)
        }
        return {
            val listeners = visible[key]
            if (listeners != null && listeners.remove(callback) && listeners.isEmpty()) {
                visible.remove(key)
                if (jobs[key]?.background == false) {
                    cancel(key)
                    remaining.add(key)
                    warmNext()
                }
                trim()
            }
        }
    }

    private fun cancel(key: Key) {
        val job = jobs.remove(key) ?: return
        job.cancelled.set(true)
        if (warmJob === job) warmJob = null
    }

    private fun start(key: Key, background: Boolean) {
        val job = Job(key, background)
        jobs[key] = job
        if (background) warmJob = job
        enqueue(if (background) 5 else 3) {
            if (!job.cancelled.get()) {
                val result = try { decode(job) } catch (_: Exception) { null }
                handler.post {
                    if (jobs[key] !== job) {
                        result?.wipe()
                    } else {
                        jobs.remove(key)
                        if (warmJob === job) warmJob = null
                        // Do not evict hot previews just to retain speculative work.
                        if (result != null) {
                            warmed.add(key)
                            val cost = result.bitmap.allocationByteCount.toLong()
                            if (visible.containsKey(key) || weight + cost <= limit) {
                                frames[key] = result
                                weight += cost
                                trim()
                            } else result.wipe()
                        }
                        visible[key]?.forEach { it(result?.bitmap) }
                        warmNext()
                    }
                }
            }
        }
    }

    private fun decode(job: Job): DecodedPhoto? {
        val (id, turns) = job.key
        val cached = native(101, id, byteArrayOf(turns.toByte()))
        if (cached.isNotEmpty()) {
            try { decodePhoto(cached, 320)?.let { return it } }
            finally { cached.fill(0) }
        }
        if (job.cancelled.get()) return null
        // Missing or unreadable originals are a per-photo error, not an unlock loop.
        val bytes = native(104, id, byteArrayOf())
        val frame = try {
            if (bytes.isEmpty() || job.cancelled.get()) return null
            decodePhoto(bytes, 320, turns) ?: return null
        } finally { bytes.fill(0) }

        if (!job.cancelled.get()) {
            // A disposable cache write must never prevent displaying a valid original.
            try {
                WipingOutput().use { stream ->
                    stream.write(turns)
                    val format = if (frame.bitmap.hasAlpha()) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG
                    if (frame.bitmap.compress(format, 90, stream) && !job.cancelled.get()) {
                        val encoded = stream.toByteArray()
                        try { native(102, id, encoded) } finally { encoded.fill(0) }
                    }
                }
            } catch (_: Exception) { /* The next cache miss can regenerate it. */ }
        }
        return frame
    }

    private fun trim() {
        if (weight <= limit) return
        val iterator = frames.entries.iterator()
        while (weight > limit && iterator.hasNext()) {
            val entry = iterator.next()
            if (entry.key in visible) continue
            iterator.remove()
            weight -= entry.value.bitmap.allocationByteCount
            retire(entry.value)
        }
    }

    private fun remove(key: Key) {
        val old = frames.remove(key) ?: return
        weight -= old.bitmap.allocationByteCount
        retire(old)
    }

    fun clear() {
        allowPreloading(false)
        jobs.values.forEach { it.cancelled.set(true) }
        jobs.clear()
        warmJob = null
        remaining.clear()
        warmed.clear()
        visible.clear()
        frames.values.forEach { it.wipe() }
        frames.clear()
        weight = 0L
        vault = ""
    }
}
