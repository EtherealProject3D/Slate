package com.etherealproject3d.slate

import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.security.MessageDigest
import java.util.UUID

private const val DRIVE_API = "https://www.googleapis.com/drive/v3"
private const val DRIVE_UPLOAD = "https://www.googleapis.com/upload/drive/v3/files"
private const val FOLDER_TYPE = "application/vnd.google-apps.folder"
private const val MAX_BACKUP_BYTES = 20 * 1024 * 1024 + 1024
private val driveId = Regex("[A-Za-z0-9_-]{1,256}")
private val objectId = Regex("[a-f0-9]{32}")

internal data class DriveAccount(val id: String, val label: String)
internal data class DriveFolder(val id: String, val name: String)
internal data class DriveBackup(val fileId: String, val photoId: String, val checksum: String, val size: Long = 0)
internal data class DriveDestination(val account: DriveAccount, val folder: DriveFolder)
internal data class DriveRecord(val fileId: String, val name: String, val checksum: String)

internal class SlateDrive(private val token: String) {
    @Volatile private var cancelled = false
    // A bounded set of readers may be fetching records or photos concurrently.
    private val active = java.util.concurrent.ConcurrentHashMap.newKeySet<HttpURLConnection>()
    @Volatile var traffic: ((Int) -> Unit)? = null
    @Volatile var retryNotice: ((String) -> Unit)? = null

    fun cancel() {
        cancelled = true
        val pending = active.toList()
        if (pending.isNotEmpty()) kotlin.concurrent.thread(name = "Slate Drive cancel") {
            pending.forEach { runCatching { it.disconnect() } }
        }
    }

    fun freshConnection() = SlateDrive(token)

    fun account(): DriveAccount {
        val user = json("$DRIVE_API/about", mapOf("fields" to "user(permissionId,emailAddress,displayName)")).getJSONObject("user")
        val id = user.getString("permissionId")
        check(id.isNotBlank()) { "Google Drive couldn’t identify this account." }
        return DriveAccount(id, user.optString("emailAddress").ifBlank { user.optString("displayName", "Google account") })
    }

    fun folders(): List<DriveFolder> = list(
        "trashed = false and mimeType = '$FOLDER_TYPE' and (name = 'Slate Vault' or appProperties has { key='slate-vault' and value='1' })",
        "id,name",
    ).mapNotNull { file ->
        val id = file.optString("id")
        if (driveId.matches(id)) DriveFolder(id, file.optString("name", "Slate Vault")) else null
    }

    fun createFolder(): DriveFolder {
        val metadata = JSONObject().put("name", "Slate Vault").put("mimeType", FOLDER_TYPE)
            .put("appProperties", JSONObject().put("slate-vault", "1"))
        val folder = postJson("$DRIVE_API/files", mapOf("fields" to "id,name"), metadata)
        val id = folder.getString("id")
        check(driveId.matches(id)) { "Google Drive returned an invalid folder." }
        return DriveFolder(id, folder.getString("name"))
    }

    fun folder(id: String): DriveFolder {
        require(driveId.matches(id))
        val folder = json("$DRIVE_API/files/$id", mapOf("fields" to "id,name,mimeType,trashed"))
        check(folder.getString("mimeType") == FOLDER_TYPE && !folder.optBoolean("trashed")) { "The linked vault’s Drive folder is unavailable." }
        return DriveFolder(folder.getString("id"), folder.getString("name"))
    }

    fun findVaultFolder(parent: DriveFolder, namespace: String): DriveFolder? {
        require(Regex("[a-f0-9]{64}").matches(namespace) && driveId.matches(parent.id))
        val matches = list("trashed = false and '${parent.id}' in parents and mimeType = '$FOLDER_TYPE' and name = '$namespace'", "id,name")
        check(matches.size <= 1) { "Duplicate vault folders found. Review Drive before continuing." }
        return matches.firstOrNull()?.let { DriveFolder(it.getString("id"), namespace) }
    }

    fun vaultFolder(parent: DriveFolder, namespace: String): DriveFolder {
        findVaultFolder(parent, namespace)?.let { return it }
        val metadata = JSONObject().put("name", namespace).put("mimeType", FOLDER_TYPE).put("parents", JSONArray().put(parent.id))
        val created = postJson("$DRIVE_API/files", mapOf("fields" to "id,name"), metadata)
        val id = created.getString("id")
        check(driveId.matches(id))
        return DriveFolder(id, namespace)
    }

    fun backups(folder: DriveFolder): List<DriveBackup> {
        require(driveId.matches(folder.id))
        return list("trashed = false and '${folder.id}' in parents", "id,name,md5Checksum,appProperties,size")
            .mapNotNull { file ->
                val fileId = file.optString("id")
                val name = file.optString("name")
                val photoId = file.optJSONObject("appProperties")?.optString("slate-id")?.takeIf(String::isNotBlank)
                    ?: name.removeSuffix(".vobj").takeIf { name.endsWith(".vobj") }
                val checksum = file.optString("md5Checksum")
                if (photoId != null && objectId.matches(photoId) && driveId.matches(fileId) && objectId.matches(checksum)) {
                    DriveBackup(fileId, photoId, checksum, file.optLong("size", 0L))
                } else null
            }
    }

    fun upload(folder: DriveFolder, id: String, ciphertext: ByteArray, existing: List<DriveBackup>): DriveBackup {
        require(driveId.matches(folder.id) && objectId.matches(id) && ciphertext.size <= MAX_BACKUP_BYTES)
        val checksum = digest("MD5", ciphertext)
        if (existing.isNotEmpty()) {
            check(existing.size == 1 && existing[0].checksum == checksum) { "Drive already contains conflicting copies of this photo." }
            return existing[0]
        }
        val metadata = JSONObject().put("name", "$id.vobj").put("parents", JSONArray().put(folder.id))
            .put("mimeType", "application/octet-stream").put("appProperties", JSONObject()
                .put("slate-id", id).put("slate-sha256", digest("SHA-256", ciphertext)))
        val boundary = "slate${UUID.randomUUID()}"
        val head = "--$boundary\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n$metadata\r\n--$boundary\r\nContent-Type: application/octet-stream\r\n\r\n".toByteArray()
        val tail = "\r\n--$boundary--\r\n".toByteArray()
        val result = JSONObject(request(DRIVE_UPLOAD, mapOf("uploadType" to "multipart", "fields" to "id,md5Checksum"),
            contentType = "multipart/related; boundary=$boundary", length = head.size + ciphertext.size + tail.size) {
            it.write(head)
            for (start in ciphertext.indices step 65_536) {
                check(!cancelled)
                val count = minOf(65_536, ciphertext.size - start)
                it.write(ciphertext, start, count)
                traffic?.invoke(count)
            }
            it.write(tail)
        }.toString(Charsets.UTF_8))
        val file = result.getString("id")
        check(driveId.matches(file) && result.optString("md5Checksum") == checksum) { "Drive couldn’t verify the uploaded backup." }
        return DriveBackup(file, id, checksum)
    }

    fun download(file: DriveBackup): ByteArray {
        require(driveId.matches(file.fileId))
        val bytes = request("$DRIVE_API/files/${file.fileId}", mapOf("alt" to "media"), limit = MAX_BACKUP_BYTES)
        check(digest("MD5", bytes) == file.checksum) { "The downloaded backup did not match its Drive checksum." }
        return bytes
    }

    fun trashBackup(folder: DriveFolder, backup: DriveBackup) {
        require(driveId.matches(folder.id) && driveId.matches(backup.fileId))
        val params = mapOf("fields" to "id,parents,trashed,md5Checksum,capabilities(canTrash)")
        val url = "$DRIVE_API/files/${backup.fileId}"
        val file = json(url, params)
        val parents = file.optJSONArray("parents") ?: JSONArray()
        check(file.optString("id") == backup.fileId && (0 until parents.length()).any { parents.getString(it) == folder.id } && file.optString("md5Checksum") == backup.checksum) {
            "This backup changed or moved. Refresh Manage backups before deleting."
        }
        if (file.optBoolean("trashed")) return
        check(file.optJSONObject("capabilities")?.optBoolean("canTrash") == true) { "This account cannot move the backup to Drive Trash." }
        val body = "{\"trashed\":true}".toByteArray()
        val response = JSONObject(request(url, mapOf("fields" to "id,trashed"), contentType = "application/json", length = body.size,
            method = "PATCH") { it.write(body) }.toString(Charsets.UTF_8))
        check(response.getString("id") == backup.fileId && response.getBoolean("trashed")) { "Drive could not confirm that the backup was moved to Trash." }
    }

    fun inventory(folder: DriveFolder): List<DriveRecord> {
        require(driveId.matches(folder.id))
        return list("trashed = false and '${folder.id}' in parents", "id,name,md5Checksum").mapNotNull { file ->
            val id=file.optString("id"); val name=file.optString("name"); val checksum=file.optString("md5Checksum")
            if (driveId.matches(id) && objectId.matches(checksum)) DriveRecord(id,name,checksum) else null
        }.sortedWith(compareBy({it.name},{it.fileId}))
    }

    fun records(prefix: String, folder: DriveFolder? = null): List<DriveRecord> {
        require(Regex("[a-zA-Z0-9._-]{1,140}").matches(prefix))
        val parent = folder?.id ?: "root"
        require(parent == "root" || driveId.matches(parent))
        return list("trashed = false and '$parent' in parents and name contains '$prefix'", "id,name,md5Checksum")
            .mapNotNull { file ->
                val name = file.optString("name")
                val id = file.optString("id")
                val checksum = file.optString("md5Checksum")
                if (name.startsWith(prefix) && driveId.matches(id) && objectId.matches(checksum)) DriveRecord(id, name, checksum) else null
            }
    }

    fun record(record: DriveRecord, limit: Int = MAX_BACKUP_BYTES): ByteArray {
        require(driveId.matches(record.fileId))
        val bytes = request("$DRIVE_API/files/${record.fileId}", mapOf("alt" to "media"), limit = limit)
        check(digest("MD5", bytes) == record.checksum) { "Drive returned a damaged sync record." }
        return bytes
    }

    fun putRecord(name: String, bytes: ByteArray, folder: DriveFolder? = null, knownMissing: Boolean = false): DriveRecord {
        require(Regex("[a-zA-Z0-9._-]{1,200}").matches(name) && bytes.size <= MAX_BACKUP_BYTES)
        val matches = if (knownMissing) emptyList() else records(name, folder).filter { it.name == name }
        val checksum = digest("MD5", bytes)
        if (matches.isNotEmpty()) {
            check(matches.all { it.checksum == checksum }) { "Drive has conflicting copies of a sync record." }
            return matches.first()
        }
        val metadata = JSONObject().put("name", name).put("mimeType", "application/octet-stream")
        if (folder != null) { require(driveId.matches(folder.id)); metadata.put("parents", JSONArray().put(folder.id)) }
        val boundary = "slate${UUID.randomUUID()}"
        val head = "--$boundary\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n$metadata\r\n--$boundary\r\nContent-Type: application/octet-stream\r\n\r\n".toByteArray()
        val tail = "\r\n--$boundary--\r\n".toByteArray()
        val result = JSONObject(request(DRIVE_UPLOAD, mapOf("uploadType" to "multipart", "fields" to "id,md5Checksum"),
            contentType = "multipart/related; boundary=$boundary", length = head.size + bytes.size + tail.size) {
            it.write(head)
            for (start in bytes.indices step 65_536) {
                check(!cancelled)
                it.write(bytes, start, minOf(65_536, bytes.size - start))
            }
            it.write(tail)
        }.toString(Charsets.UTF_8))
        val id = result.getString("id")
        check(driveId.matches(id) && result.optString("md5Checksum") == checksum) { "Drive could not verify the sync record." }
        return DriveRecord(id, name, checksum)
    }

    private fun list(query: String, fields: String): List<JSONObject> {
        val result = mutableListOf<JSONObject>()
        var page = ""
        do {
            val params = mutableMapOf("q" to query, "pageSize" to "1000", "fields" to "nextPageToken,incompleteSearch,files($fields)")
            if (page.isNotEmpty()) params["pageToken"] = page
            val response = json("$DRIVE_API/files", params)
            check(!response.optBoolean("incompleteSearch")) { "Google Drive returned an incomplete list." }
            val files = response.optJSONArray("files") ?: JSONArray()
            for (i in 0 until files.length()) result.add(files.getJSONObject(i))
            val next = response.optString("nextPageToken")
            check(result.size <= 120_000 && (next.isEmpty() || next != page)) { "Google Drive returned too many files." }
            page = next
        } while (page.isNotEmpty())
        return result
    }

    private fun json(url: String, params: Map<String, String>) = JSONObject(request(url, params).toString(Charsets.UTF_8))

    private fun postJson(url: String, params: Map<String, String>, body: JSONObject): JSONObject {
        val bytes = body.toString().toByteArray()
        return JSONObject(request(url, params, contentType = "application/json; charset=UTF-8", length = bytes.size) {
            it.write(bytes)
        }.toString(Charsets.UTF_8))
    }

    private fun request(url: String, params: Map<String, String>, limit: Int = 2 * 1024 * 1024,
                        contentType: String? = null, length: Int = 0, method: String = "POST", write: ((OutputStream) -> Unit)? = null): ByteArray {
        // Only repeat reads. A failed response to a write can mean Drive already committed it.
        if (write != null) return requestOnce(url, params, limit, contentType, length, method, write)
        var attempt = 1
        while (true) {
            try {
                return requestOnce(url, params, limit, null, 0, method, null)
            } catch (error: java.io.IOException) {
                check(!cancelled) { "Transfer paused." }
                if (attempt >= 3) throw IllegalStateException(
                    "Drive stopped responding after 3 attempts. Check your connection and try again.", error)
                retryNotice?.invoke("Waiting for Drive · attempt ${attempt + 1} of 3")
                repeat(5 * attempt) {
                    check(!cancelled) { "Transfer paused." }
                    Thread.sleep(100)
                }
                attempt++
            }
        }
    }

    private fun requestOnce(url: String, params: Map<String, String>, limit: Int,
                            contentType: String?, length: Int, method: String,
                            write: ((OutputStream) -> Unit)?): ByteArray {
        check(!cancelled)
        val query = params.entries.joinToString("&") { (key, value) -> "$key=${URLEncoder.encode(value, "UTF-8")}" }
        val connection = URL("$url?$query").openConnection() as HttpURLConnection
        active.add(connection)
        try {
            check(!cancelled)
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = 15_000
            connection.setRequestProperty("Authorization", "Bearer $token")
            if (write != null) {
                connection.requestMethod = method
                connection.doOutput = true
                connection.setRequestProperty("Content-Type", contentType)
                connection.setFixedLengthStreamingMode(length)
                connection.outputStream.use(write)
            }
            val code = connection.responseCode
            if (code == 408 || code == 429 || code in 500..599) throw java.io.IOException("Drive temporarily unavailable (HTTP $code).")
            if (code !in 200..299) error(when (code) {
                401 -> "Drive access expired. Reconnect to Google Drive."
                403 -> "Google Drive refused access. Check the account, Drive API, and Android registration."
                404 -> "Google Drive couldn’t find the selected folder or backup."
                else -> "Google Drive could not complete the request (HTTP $code)."
            })
            return connection.inputStream.use { input ->
                // Avoid a second 20 MiB array for large photos with a known length.
                val expected = connection.contentLengthLong
                check(expected <= limit) { "Google Drive response exceeded Slate’s size limit." }
                if (expected >= 0 && connection.contentEncoding.isNullOrEmpty()) {
                    val bytes = ByteArray(expected.toInt())
                    var offset = 0
                    while (offset < bytes.size) {
                        check(!cancelled)
                        val count = input.read(bytes, offset, minOf(65_536, bytes.size - offset))
                        if (count < 0) throw java.io.EOFException("Incomplete Drive response.")
                        offset += count
                        traffic?.invoke(count)
                    }
                    check(input.read() == -1) { "Unexpected Drive file length." }
                    return@use bytes
                }
                val output = ByteArrayOutputStream()
                val buffer = ByteArray(8192)
                while (true) {
                    check(!cancelled)
                    val read = input.read(buffer)
                    if (read < 0) break
                    check(output.size() + read <= limit) { "Google Drive response exceeded Slate’s size limit." }
                    output.write(buffer, 0, read)
                    traffic?.invoke(read)
                }
                output.toByteArray()
            }
        } finally {
            active.remove(connection)
            connection.disconnect()
        }
    }

    private fun digest(algorithm: String, bytes: ByteArray): String = MessageDigest.getInstance(algorithm)
        .digest(bytes).joinToString("") { "%02x".format(it) }
}
