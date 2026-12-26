package com.etherealproject3d.slate

import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

internal data class SyncPreview(
    val folder: DriveFolder?,
    val namespace: String,
    val parent: DriveFolder,
    val rows: List<DriveRecord>,
    val prefix: String,
    val incoming: List<String>,
    val plan: JSONObject,
    val legacy: List<DriveRecord>
) {
    fun ids(name: String): List<String> = plan.getJSONArray(name).let { a -> List(a.length()) { a.getString(it) } }
    val unavailable get() = ids("missing_photos").size
    val conflicts get() = ids("conflicts").size
    val empty get() = incoming.isEmpty() && ids("download_photos").isEmpty() &&
        ids("upload_records").isEmpty() && ids("upload_photos").isEmpty() && unavailable == 0 && conflicts == 0

    fun summary(direction: String = "sync"): String {
        if (empty) return "This device is up to date."
        val lines = mutableListOf<String>()
        if (direction != "upload") lines += "Download · ${ids("download_photos").size} photos · ${incoming.size} library changes"
        if (direction != "download") lines += "Upload · ${ids("upload_photos").size} photos · ${ids("upload_records").size} library changes"
        if (unavailable > 0) lines += "$unavailable photos still need uploading from another device."
        if (conflicts > 0) lines += "$conflicts conflicting backups. Run full verification before syncing."
        return lines.joinToString("\n")
    }
}

internal data class SyncReport(val uploaded: Int, val downloaded: Int, val failed: Int, val firstFailure: String?)

// Only encrypted network reads run in parallel. The owner consumes a bounded window
// of results and serializes all vault operations, including the durable checkpoints.
internal fun <T> readBatches(
    items: List<T>, width: Int, checkActive: () -> Unit,
    read: (T) -> ByteArray, accept: (T, Result<ByteArray>) -> Unit
) {
    if (items.isEmpty()) return
    val pool = Executors.newFixedThreadPool(width.coerceIn(1, 4))
    try {
        for (batch in items.chunked(width.coerceIn(1, 4))) {
            checkActive()
            val reads = batch.map { item -> pool.submit<Result<ByteArray>> { runCatching { read(item) } } }
            for ((i, job) in reads.withIndex()) {
                // A slow file can take minutes. The inactivity watchdog,
                // socket read timeout and explicit pause govern cancellation.
                while (!job.isDone) {
                    checkActive()
                    try {
                        job.get(250, TimeUnit.MILLISECONDS)
                    } catch (_: java.util.concurrent.TimeoutException) {
                        continue
                    }
                }
                val bytes = job.get()
                checkActive()
                accept(batch[i], bytes)
            }
        }
    } finally {
        pool.shutdownNow()
    }
}

private val catalogName = Regex("slate-catalog-v1-([0-9]{1,6})-([a-f0-9]{64})")
private val validChange = Regex("[a-f0-9]{64}")
private val validPhoto = Regex("[a-f0-9]{32}\\.vobj")
private fun digest(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes)
    .joinToString("") { "%02x".format(it) }
private fun ByteArray.ids() = toString(Charsets.UTF_8).lineSequence().filter(String::isNotBlank).toSet()

internal class DriveSync(
    private val client: SlateDrive,
    private val checkActive: () -> Unit,
    private val progress: (String, Int, Int) -> Unit,
    private val vault: (Int, String, ByteArray) -> ByteArray
) {
    private fun call(op: Int, id: String = "", data: ByteArray = byteArrayOf()): ByteArray {
        checkActive()
        return vault(op, id, data)
    }

    private fun stageRecords(records: Map<String, DriveRecord>, incoming: List<String>, rows: List<DriveRecord>) {
        if (incoming.isEmpty()) return
        val staged = call(98).ids().toMutableSet()
        val catalog = rows.mapNotNull { row ->
            catalogName.matchEntire(row.name)?.let { it.groupValues[1].toInt() to row }
        }.maxByOrNull { it.first }?.second
        if (catalog != null && incoming.count { it !in staged } >= 4) {
            progress("Opening the backup catalog", 0, 0)
            // A catalog is only an optimization. Never trust its contents or its
            // count as evidence that any individual record is present in Drive.
            val blob = runCatching { client.record(catalog) }.getOrNull()
            checkActive()
            if (blob != null && digest(blob) == catalog.name.substringAfterLast('-')) {
                staged += call(97, data = blob).ids()
            }
        }
        val missing = incoming.filterNot { it in staged }
        var done = incoming.size - missing.size
        progress("Reading library changes", done, incoming.size)
        readBatches(missing, 4, checkActive, { client.record(records.getValue(it), 1024) }) { id, result ->
            val blob = result.getOrThrow()
            check(digest(blob) == id) { "A library change did not match this backup. Check Drive and try again." }
            check(call(99, data = blob).toString(Charsets.UTF_8) == id) { "Could not save a library change." }
            done++
            if (done % 4 == 0 || done == incoming.size) progress("Reading library changes", done, incoming.size)
        }
    }

    private fun legacyRows(parent: DriveFolder, rows: List<DriveRecord>, prefix: String): List<DriveRecord> {
        if (rows.any { it.name == "slate-migration-v1" }) return emptyList()
        // Old backups may share the parent folder. Only this vault's authenticated
        // journal decides which files to request. Never copy or modify them on download.
        val older = client.records(prefix, parent)
        if (older.isEmpty()) return emptyList()
        return (older + client.backups(parent).map { DriveRecord(it.fileId, "${it.photoId}.vobj", it.checksum) })
            .sortedBy { it.fileId }
    }

    fun prepare(parent: DriveFolder): SyncPreview {
        progress("Finding this vault in Drive", 0, 0)
        val prefix = "slate-sync-${call(33).toString(Charsets.UTF_8)}-change-"
        val namespace = call(47).toString(Charsets.UTF_8)
        val folder = client.findVaultFolder(parent, namespace)
        progress("Checking the backup list", 0, 0)
        val rows = folder?.let(client::inventory).orEmpty()
        val legacy = legacyRows(parent, rows, prefix)
        val all = rows + legacy
        val local = call(34).ids()
        val records = all.filter { it.name.startsWith(prefix) }.groupBy { it.name.removePrefix(prefix) }
            .mapValues { (id, copies) ->
                check(validChange.matches(id) && copies.map { it.checksum }.distinct().size == 1) { "Conflicting library changes in Drive." }
                copies.first()
            }
        val photos = all.filter { validPhoto.matches(it.name) }.groupBy { it.name.removeSuffix(".vobj") }
            .mapValues { (_, copies) ->
                check(copies.map { it.checksum }.distinct().size == 1) { "Conflicting photo copies in Drive. Review cloud backups." }
                copies.first().checksum
            }
        val incoming = records.keys.filterNot { it in local }
        stageRecords(records, incoming, rows)
        progress("Checking files on this device", 0, 0)
        val needed = call(83).ids()
        var done = 0
        for (batch in needed.chunked(8)) {
            call(84, data = batch.joinToString("\n").toByteArray())
            done += batch.size
            progress("Checking files on this device", done, needed.size)
        }
        val input = JSONObject().put("remote_ids", JSONArray(records.keys.toList()))
            .put("photos", JSONObject(photos)).put("changes", JSONArray())
        progress("Comparing this device with Drive", 0, 0)
        val plan = JSONObject(call(82, data = input.toString().toByteArray()).toString(Charsets.UTF_8))
        return SyncPreview(folder, namespace, parent, rows, prefix, incoming, plan, legacy)
    }

    fun stillCurrent(preview: SyncPreview): Boolean {
        progress("Confirming the backup is current", 0, 0)
        val current = client.findVaultFolder(preview.parent, preview.namespace)
        if (current != preview.folder) return false
        val rows = current?.let(client::inventory).orEmpty()
        return rows == preview.rows && legacyRows(preview.parent, rows, preview.prefix) == preview.legacy
    }

    private fun publishCatalog(preview: SyncPreview, folder: DriveFolder, records: List<String>) {
        val known = preview.rows.asSequence().map { it.name }.filter { it.startsWith(preview.prefix) }
            .map { it.removePrefix(preview.prefix) }.toMutableSet()
        known += records
        if (known.isEmpty()) return
        progress("Preparing a faster first download for new devices", 0, 0)
        val bundle = call(96, data = known.joinToString("\n").toByteArray())
        if (bundle.isEmpty()) return
        val count = java.nio.ByteBuffer.wrap(bundle).order(java.nio.ByteOrder.LITTLE_ENDIAN).getInt(8)
        val name = "slate-catalog-v1-$count-${digest(bundle)}"
        if (preview.rows.none { it.name == name }) {
            checkActive()
            // Catalog publication is optional. All individual records remain available.
            runCatching { client.putRecord(name, bundle, folder) }
            checkActive()
        }
    }

    fun transfer(preview: SyncPreview, mode: String): Pair<SyncReport, DriveFolder?> {
        check(preview.conflicts == 0) { "Some backups conflict with this device. Run full verification first." }
        val upload = mode != "download"
        val download = mode != "upload"
        var folder = preview.folder
        var uploaded = 0
        var downloaded = 0
        var failed = 0
        var firstFailure: String? = null
        fun failure(error: Throwable) {
            checkActive()
            if (error is java.util.concurrent.ExecutionException ||
                error.message.orEmpty().contains("access expired", true) ||
                error.message.orEmpty().contains("refused access", true)) throw error
            failed++
            if (firstFailure == null) firstFailure = error.message ?: "A file could not be transferred."
            // Stop on an outage instead of waiting through identical retries for the whole vault.
            if (error.cause is java.io.IOException || error is java.io.IOException) throw error
        }
        if (download) {
            var done = 0
            for (batch in preview.incoming.chunked(64)) {
                progress("Saving library changes", done, preview.incoming.size)
                val more = if (done + batch.size < preview.incoming.size) "more" else ""
                call(100, more, data = batch.joinToString("\n").toByteArray())
                done += batch.size
            }
            call(44)
        }
        if (upload) {
            val destination = folder ?: client.vaultFolder(preview.parent, preview.namespace)
            folder = destination
            val records = preview.ids("upload_records")
            for ((index, id) in records.withIndex()) {
                progress("Uploading library changes", index, records.size)
                client.putRecord("${preview.prefix}$id", call(35, id), destination, knownMissing = true)
            }
            val uploads = preview.ids("upload_photos")
            for ((index, id) in uploads.withIndex()) {
                progress("Uploading photos", index, uploads.size)
                runCatching { client.upload(destination, id, call(38, id), emptyList()) }
                    .onSuccess { uploaded++ }.onFailure(::failure)
            }
            if (preview.legacy.isEmpty()) publishCatalog(preview, destination, records)
        }
        if (download) {
            val downloads = preview.ids("download_photos")
            val copies = (preview.legacy + preview.rows).associateBy { it.name }
            val width = if (Runtime.getRuntime().maxMemory() >= 256L * 1024 * 1024) 2 else 1
            if (downloads.isNotEmpty()) progress("Downloading photos", 0, downloads.size)
            var done = 0
            readBatches(downloads, width, checkActive,
                { id -> client.record(copies.getValue("$id.vobj")) }) { id, result ->
                result.onSuccess { bytes ->
                    call(41, id, bytes)
                    downloaded++
                }.onFailure(::failure)
                done++
                progress("Downloading photos", done, downloads.size)
            }
            progress("Updating albums and photo order", 0, 0)
            call(39)
        }
        return SyncReport(uploaded, downloaded, failed, firstFailure) to folder
    }
}
