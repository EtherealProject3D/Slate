package com.etherealproject3d.slate

import android.app.Activity
import android.content.Intent
import android.content.SharedPreferences
import android.net.Uri
import android.provider.Settings
import android.util.Base64
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.*
import java.security.spec.X509EncodedKeySpec
import kotlin.concurrent.thread

private const val REPO = "https://api.github.com/repos/EtherealProject3D/Slate/releases"
private const val CLEANUP_DONE = "legacy_access_removed"

// 0.8.0 stored a read token separately from all vault and Drive credentials.
// Disconnected installs may still have the old Keystore entry.
internal fun removeLegacyUpdateAccess(prefs: SharedPreferences, deleteKey: (String) -> Unit) {
    prefs.edit().remove("access").apply()
    runCatching { deleteKey("slate-github-read-v1") }
        .onSuccess { prefs.edit().putBoolean(CLEANUP_DONE, true).apply() }
}

private data class Package(val label: String, val id: Long, val size: Int, val hash: String)
private class UpdateError(message: String) : Exception(message)

internal class SlateUpdates(private val activity: Activity) {
    private val prefs = activity.getSharedPreferences("slate_updates", 0)
    private var auto by mutableStateOf(prefs.getBoolean("auto", false))
    private var busy by mutableStateOf(false)
    private var latest by mutableStateOf<Package?>(null)
    private var message by mutableStateOf("")
    val available get() = latest != null

    init {
        if (!prefs.getBoolean(CLEANUP_DONE, false) || prefs.contains("access")) {
            thread(name = "Slate update cleanup") {
                removeLegacyUpdateAccess(prefs) { alias ->
                    val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                    if (store.containsAlias(alias)) store.deleteEntry(alias)
                }
            }
        }
        if (auto) check()
    }

    private fun fetch(id: Long = 0, limit: Int): ByteArray {
        val api = if (id == 0L) "$REPO/latest" else "$REPO/assets/$id"
        var url = URL(api)
        repeat(3) { hop ->
            val connection = url.openConnection() as HttpURLConnection
            try {
                connection.instanceFollowRedirects = false
                connection.connectTimeout = 15000
                connection.readTimeout = 30000
                connection.useCaches = false
                connection.setRequestProperty("User-Agent", "Slate-Android")
                if (hop == 0) {
                    connection.setRequestProperty("Accept", if (id == 0L) "application/vnd.github+json" else "application/octet-stream")
                }
                when (connection.responseCode) {
                    200 -> return connection.inputStream.use { stream ->
                        val out = java.io.ByteArrayOutputStream()
                        val buffer = ByteArray(65536)
                        while (true) {
                            val count = stream.read(buffer)
                            if (count < 0) break
                            require(out.size() + count <= limit)
                            out.write(buffer, 0, count)
                            if (activity.isDestroyed) throw UpdateError("Download stopped.")
                        }
                        out.toByteArray()
                    }
                    301, 302, 303, 307, 308 -> {
                        url = URL(connection.getHeaderField("Location") ?: error("Redirect"))
                        require(id > 0 && url.protocol == "https" && url.host.endsWith(".githubusercontent.com"))
                    }
                    403, 429 -> throw UpdateError("GitHub is limiting update requests. Try again later.")
                    404 -> throw UpdateError("The release is unavailable. Check again later.")
                    else -> throw UpdateError("GitHub is unavailable. Try again later.")
                }
            } finally { connection.disconnect() }
        }
        error("Too many redirects")
    }

    private fun run(label: String, work: () -> (() -> Unit)) {
        if (busy) return
        busy = true
        message = label
        thread(name = "Slate update") {
            val result = runCatching(work)
            activity.runOnUiThread {
                busy = false
                if (!activity.isDestroyed && !activity.isFinishing) {
                    runCatching { result.getOrThrow().invoke() }.onFailure {
                        message = when (it) {
                            is UpdateError -> it.message.orEmpty()
                            is java.io.IOException -> "Connection interrupted. Check your network and try again."
                            else -> "Could not verify the update or open the installer. No changes made."
                        }
                    }
                }
            }
        }
    }

    private fun check() {
        latest = null
        run("Checking GitHub…") {
            val release = JSONObject(String(fetch(limit = 512000), Charsets.UTF_8))
            val assets = release.getJSONArray("assets")
            fun id(name: String): Long = (0 until assets.length()).map { assets.getJSONObject(it) }
                .single { it.getString("name") == name }.getLong("id").also { require(it > 0) }
            val data = fetch(id("slate-update.json"), 32768)
            val signature = fetch(id("slate-update.sig"), 512)
            val publicKey = activity.resources.openRawResource(R.raw.update_public).use { it.readBytes() }
            val key = KeyFactory.getInstance("RSA").generatePublic(X509EncodedKeySpec(Base64.decode(publicKey, Base64.DEFAULT)))
            require(Signature.getInstance("SHA256withRSA").run { initVerify(key); update(data); verify(signature) })
            val info = JSONObject(String(data, Charsets.UTF_8))
            val version = info.getString("version")
            require("v$version" == release.getString("tag_name"))
            val item = info.getJSONObject("android")
            val size = item.getInt("size")
            require(size in 1..67108864 && item.getString("name") == "Slate-Android-$version.apk")
            val candidate = Package(version, id(item.getString("name")), size, item.getString("sha256"))
            val newer = info.getInt("androidCode") > BuildConfig.VERSION_CODE
            val finish: () -> Unit = {
                latest = if (newer) candidate else null
                message = if (newer) "Slate $version available\n" + info.getString("notes") else "You’re up to date."
            }
            finish
        }
    }

    private fun install(item: Package) {
        if (!activity.packageManager.canRequestPackageInstalls()) {
            message = "Allow updates from Slate in Android, then return and tap Install."
            runCatching {
                activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + activity.packageName)))
            }
            return
        }
        run("Downloading and checking Slate " + item.label + "…") {
            val bytes = fetch(item.id, item.size)
            val digest = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
            require(bytes.size == item.size && digest.equals(item.hash, true))
            val file = File(File(activity.cacheDir, "updates").apply { mkdirs() }, "slate.apk")
            file.writeBytes(bytes)
            val uri = FileProvider.getUriForFile(activity, activity.packageName + ".updates", file)
            val finish: () -> Unit = {
                message = "Ready to install."
                activity.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION))
            }
            finish
        }
    }

    @Composable
    fun Panel() {
        Card(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("Slate " + BuildConfig.VERSION_NAME, style = MaterialTheme.typography.titleLarge)
                Row(Modifier.fillMaxWidth()) {
                    Text("Check on startup", Modifier.weight(1f).padding(vertical = 12.dp))
                    Switch(auto, { enabled ->
                        auto = enabled
                        prefs.edit().putBoolean("auto", enabled).apply()
                    })
                }
                Text(
                    message.ifEmpty { "You choose when to download and install updates." },
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
                latest?.let { item ->
                    Button(onClick = { install(item) }, enabled = !busy) { Text("Install Slate " + item.label) }
                }
                OutlinedButton(onClick = ::check, enabled = !busy) { Text("Check for updates") }
            }
        }
    }
}
