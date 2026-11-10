package com.etherealproject3d.slate

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

private val SlateColors = darkColorScheme(
    primary = Color(0xFFA0CAFF),
    onPrimary = Color(0xFF00325A),
    background = Color(0xFF12161D),
    surface = Color(0xFF161C25),
    onBackground = Color(0xFFE0E7F1),
    onSurface = Color(0xFFE0E7F1),
    onSurfaceVariant = Color(0xFFAEBBCD),
    outline = Color(0xFF8294AC),
)

private enum class VaultKind { Loading, New, Passphrase, Pin, Unavailable }

private const val MAX_IMPORT_BATCH = 50
private const val PENDING_PHOTOS = "slate.pendingPhotos"

internal class PhotoImports : ViewModel() {
    val pending = ArrayDeque<Uri>()
    var initialized = false
    var active: Uri? = null
    var imported = 0
    var skipped = 0
    var lastError: String? = null
}

class MainActivity : ComponentActivity() {
    private val worker = Executors.newSingleThreadExecutor()
    private val epoch = AtomicLong(0)
    private val handler = Handler(Looper.getMainLooper())
    private var unlocked by mutableStateOf(false)
    private var busy by mutableStateOf(false)
    private var pass by mutableStateOf("")
    private var confirmation by mutableStateOf("")
    private var recovering by mutableStateOf(false)
    private var kind by mutableStateOf(VaultKind.Loading)
    private var failedPins = 0
    private var retryAt = 0L
    private var retrySeconds by mutableIntStateOf(0)
    private var recoveryInput by mutableStateOf("")
    private var recoveryOutput by mutableStateOf("")
    private var status by mutableStateOf("Checking this device for a vault…")
    private var ids by mutableStateOf(emptyList<String>())
    private var openedPhoto by mutableStateOf<DecodedPhoto?>(null)
    private var openedId by mutableStateOf<String?>(null)
    private val unreadablePhotos = mutableSetOf<String>()
    private var failedReadEpoch = -1L // Accessed only on the worker.
    private val imports by viewModels<PhotoImports>()
    private var resumed = false
    private lateinit var root: File
    private fun native(op: Int, pass: ByteArray = byteArrayOf(), device: ByteArray = byteArrayOf(),
                       data: ByteArray = byteArrayOf(), name: String = ""): ByteArray =
        CoreBridge.call(op, root.absolutePath, pass, device, data, name)
    private val picker = registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(MAX_IMPORT_BATCH)) { uris ->
        if (uris.isNotEmpty() && imports.pending.isEmpty()) {
            val selected = uris.distinct()
            imports.imported = 0
            imports.skipped = (selected.size - MAX_IMPORT_BATCH).coerceAtLeast(0)
            imports.lastError = if (imports.skipped > 0) "Select up to $MAX_IMPORT_BATCH photos at a time." else null
            selected.take(MAX_IMPORT_BATCH).forEach { uri ->
                runCatching { contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
                imports.pending.addLast(uri)
            }
            status = pendingImportMessage()
            importPendingPhoto()
        }
    }

    private fun pendingImportMessage(): String {
        val count = imports.pending.size
        return if (count == 1) "1 photo selected. Unlock Slate to import it."
        else "$count photos selected. Unlock Slate to import them."
    }

    private fun releasePhoto(uri: Uri) {
        runCatching { contentResolver.releasePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
    }

    private fun importPendingPhoto() {
        if (!resumed || !unlocked || busy || imports.active != null) return
        val uri = imports.pending.firstOrNull() ?: return
        imports.active = uri
        importPhoto(uri)
    }
    private fun clearPhoto() {
        openedPhoto?.wipe()
        openedPhoto = null
        openedId = null
    }
    private fun lock() {
        epoch.incrementAndGet(); unlocked = false
        pass = ""; confirmation = ""; recovering = false; recoveryInput = ""; recoveryOutput = ""
        ids = emptyList(); clearPhoto(); busy = false
        status = if (imports.pending.isEmpty()) "Vault locked." else pendingImportMessage()
        worker.execute { runCatching { native(6) } }
    }
    private val timer = object : Runnable {
        override fun run() {
            retrySeconds = ((retryAt - SystemClock.elapsedRealtime() + 999) / 1000).toInt().coerceAtLeast(0)
            importPendingPhoto()
            if (unlocked && !busy) {
                val token = epoch.get()
                worker.execute {
                    val active = runCatching { native(7).firstOrNull() == 1.toByte() }.getOrDefault(false)
                    runOnUiThread { if (token == epoch.get() && !active) lock() }
                }
            }
            handler.postDelayed(this, 1000)
        }
    }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        root = File(noBackupFilesDir, "vault")
        if (!imports.initialized) {
            imports.initialized = true
            savedInstanceState?.getStringArrayList(PENDING_PHOTOS)?.take(MAX_IMPORT_BATCH)
                ?.forEach { imports.pending.addLast(Uri.parse(it)) }
            contentResolver.persistedUriPermissions
                .filter { it.isReadPermission && it.uri !in imports.pending }
                .forEach { releasePhoto(it.uri) }
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        handler.post(timer)
        setContent {
            MaterialTheme(colorScheme = SlateColors) {
                Surface(Modifier.fillMaxSize()) {
                    val content = Modifier.windowInsetsPadding(WindowInsets.safeDrawing).padding(24.dp)
                    Column(if (unlocked) content.fillMaxSize() else content.verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("Slate", style = MaterialTheme.typography.headlineLarge)
                        Text(status)
                        if (!unlocked) {
                            if (kind in listOf(VaultKind.New, VaultKind.Pin, VaultKind.Passphrase)) {
                                UnlockForm()
                            } else if (kind == VaultKind.Unavailable) {
                                Button(onClick = { readVaultKind() }) { Text("Check vault again") }
                            }
                        } else {
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Button(onClick = {
                                    picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                                }, enabled = !busy && imports.pending.isEmpty()) { Text("Import photos") }
                                OutlinedButton(onClick = { lock() }) { Text("Lock") }
                            }
                            if (recoveryOutput.isNotEmpty()) {
                                Text("Save this recovery key somewhere safe and separate. It disappears when locked.")
                                SelectionContainer { Text(recoveryOutput) }
                            }
                            val photo = openedPhoto
                            val photoId = openedId
                            if (photo != null && photoId != null) {
                                BackHandler { if (!busy) clearPhoto() }
                                key(photoId) {
                                    PhotoViewer(photo, ids.indexOf(photoId), ids.size, busy, Modifier.weight(1f),
                                        onBack = { clearPhoto() }, onBrowse = { step ->
                                            val index = ids.indexOf(photoId)
                                            if (index >= 0) ids.getOrNull(index + step)?.let(::view)
                                        })
                                }
                            } else if (ids.isEmpty()) {
                                Text("No photos yet.", color = MaterialTheme.colorScheme.onSurfaceVariant)
                            } else {
                                LazyVerticalGrid(
                                    columns = GridCells.Adaptive(minSize = 112.dp),
                                    modifier = Modifier.weight(1f),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    itemsIndexed(ids, key = { _, id -> id }) { index, id -> PhotoTile(id, index + 1) }
                                }
                            }
                        }
                        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                }
            }
        }
    }

    @Composable
    private fun PhotoTile(id: String, number: Int) {
        var thumbnail by remember(id) { mutableStateOf<Bitmap?>(null) }
        var unavailable by remember(id) { mutableStateOf(false) }
        DisposableEffect(id) {
            val disposed = AtomicBoolean(false)
            if (id in unreadablePhotos) {
                unavailable = true
            } else {
                loadPhoto(id, 320, disposed) { photo ->
                    thumbnail = photo?.bitmap
                    unavailable = photo == null
                }
            }
            onDispose {
                disposed.set(true)
                thumbnail?.eraseColor(0)
                thumbnail?.recycle()
            }
        }
        ElevatedCard(onClick = { view(id) }, enabled = !busy && !unavailable, modifier = Modifier.aspectRatio(1f)) {
            val photo = thumbnail
            if (photo != null) {
                Image(photo.asImageBitmap(), "Photo $number", Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            } else {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(if (unavailable) "Preview unavailable" else "Loading photo $number…",
                        modifier = Modifier.padding(8.dp), style = MaterialTheme.typography.bodySmall)
                }
            }
        }
    }

    @Composable
    private fun UnlockForm() {
        val creating = kind == VaultKind.New
        val settingPin = creating || recovering
        val pin = settingPin || kind == VaultKind.Pin
        val waiting = !settingPin && pin && retrySeconds > 0
        val ready = when {
            settingPin -> pass.length == 4 && pass == confirmation && (!recovering || recoveryInput.length == 64)
            pin -> pass.length == 4
            else -> pass.isNotEmpty()
        }
        val submit: () -> Unit = {
            if (!busy && !waiting && ready) {
                authenticate(when {
                    creating -> CoreBridge.CREATE_PIN
                    recovering -> CoreBridge.RECOVER_TO_PIN
                    else -> CoreBridge.UNLOCK
                })
            }
        }
        OutlinedTextField(
            pass,
            { value -> if (pin) {
                if (value.length <= 4 && value.all { it in '0'..'9' }) pass = value
            } else if (value.length <= 1024) pass = value },
            label = { Text(if (pin) "Four-digit PIN" else "Vault passphrase") },
            enabled = !busy && !waiting,
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(
                keyboardType = if (pin) KeyboardType.NumberPassword else KeyboardType.Password,
                imeAction = if (settingPin) ImeAction.Next else ImeAction.Done,
            ),
            keyboardActions = KeyboardActions(onDone = { if (!settingPin) submit() }),
        )
        if (settingPin) {
            OutlinedTextField(
                confirmation,
                { value -> if (value.length <= 4 && value.all { it in '0'..'9' }) confirmation = value },
                label = { Text("Confirm PIN") },
                enabled = !busy,
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                isError = confirmation.length == 4 && confirmation != pass,
                supportingText = { if (confirmation.length == 4 && confirmation != pass) Text("The PINs don’t match.") },
            )
        }
        if (recovering) {
            OutlinedTextField(
                recoveryInput,
                { if (it.length <= 64) recoveryInput = it },
                label = { Text("Recovery key") },
                enabled = !busy,
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
        }
        Button(
            onClick = submit,
            enabled = !busy && !waiting && ready,
        ) {
            Text(when {
                creating -> "Create vault"
                recovering -> "Recover and set PIN"
                waiting -> "Try again in ${retrySeconds}s"
                else -> "Unlock"
            })
        }
        if (!creating) {
            TextButton(onClick = {
                pass = ""; confirmation = ""; recoveryInput = ""; recovering = !recovering
            }, enabled = !busy) { Text(if (recovering) "Back to unlock" else "Use recovery key") }
        }
    }

    private fun readVaultKind(updateStatus: Boolean = true) {
        val token = epoch.get()
        worker.execute {
            val detected = runCatching {
                when (native(CoreBridge.VAULT_KIND).single().toInt()) {
                    0 -> VaultKind.New
                    1 -> VaultKind.Passphrase
                    2 -> VaultKind.Pin
                    else -> VaultKind.Unavailable
                }
            }.getOrDefault(VaultKind.Unavailable)
            runOnUiThread {
                if (token != epoch.get() || unlocked) return@runOnUiThread
                kind = detected
                if (updateStatus) status = when (detected) {
                    VaultKind.New -> "Choose a PIN for your encrypted vault on this device."
                    VaultKind.Pin -> if (imports.pending.isEmpty()) "Enter your PIN to unlock Slate." else pendingImportMessage()
                    VaultKind.Passphrase -> if (imports.pending.isEmpty()) "Enter the passphrase for your existing vault." else pendingImportMessage()
                    else -> "Could not read the vault on this device."
                }
            }
        }
    }

    private fun authenticate(op: Int) {
        val token = epoch.incrementAndGet()
        val pinAttempt = op == CoreBridge.UNLOCK && kind == VaultKind.Pin
        val password = pass.toByteArray(Charsets.UTF_8)
        val recovery = recoveryInput.toByteArray(Charsets.UTF_8)
        pass = ""; confirmation = ""; recoveryInput = ""; busy = true
        worker.execute {
            var key: ByteArray? = null
            var result: ByteArray? = null
            try {
                check(token == epoch.get()) { "Vault locked." }
                check(op != CoreBridge.CREATE_PIN || !File(root, "vault.header").exists()) { "Vault already exists." }
                key = DeviceSecret(root).readOrCreate(op != CoreBridge.UNLOCK, op == CoreBridge.RECOVER_TO_PIN)
                result = native(op, password, key, recovery)
                if (token != epoch.get()) { native(6); return@execute }
                val listed = native(4).toString(Charsets.UTF_8).lines().filter { it.isNotEmpty() }
                val output = result.toString(Charsets.UTF_8)
                runOnUiThread {
                    if (token == epoch.get()) {
                        if (op != CoreBridge.UNLOCK) kind = VaultKind.Pin
                        failedPins = 0; retryAt = 0; retrySeconds = 0; recovering = false
                        unlocked = true; ids = listed; recoveryOutput = output; busy = false
                        status = "Vault unlocked. Photos stay encrypted on this device."
                        importPendingPhoto()
                    }
                }
            } catch (e: Exception) {
                runCatching { native(6) }
                runOnUiThread {
                    if (token == epoch.get()) {
                        lock(); busy = false
                        if (pinAttempt && ++failedPins >= 5) {
                            retryAt = SystemClock.elapsedRealtime() + 30_000
                            retrySeconds = 30
                            failedPins = 0
                        }
                        status = e.message ?: "Vault operation failed."
                        readVaultKind(updateStatus = false)
                    }
                }
            }
            finally { password.fill(0); recovery.fill(0); key?.fill(0); result?.fill(0) }
        }
    }
    private fun importPhoto(uri: Uri) {
        val token = epoch.get(); busy = true
        val processed = imports.imported + imports.skipped
        status = "Importing photo ${processed + 1} of ${processed + imports.pending.size}…"
        worker.execute {
            var bytes: ByteArray? = null
            var id: String? = null
            var error: String? = null
            var vaultOperation = false
            try {
                if (token != epoch.get()) return@execute
                bytes = contentResolver.openInputStream(uri)?.use { stream ->
                    // Bounded copy works on minSdk 26 (InputStream.readNBytes needs newer Android).
                    val output = WipingOutput()
                    val chunk = ByteArray(8192)
                    try {
                        var remaining = 20 * 1024 * 1024 + 1
                        while (remaining > 0) {
                            val read = stream.read(chunk, 0, minOf(chunk.size, remaining))
                            if (read < 0) break
                            if (read == 0) continue
                            output.write(chunk, 0, read); remaining -= read
                        }
                        output.toByteArray()
                    } finally { chunk.fill(0); output.close() }
                } ?: error("Unable to read the selected photo.")
                check(bytes.size <= 20 * 1024 * 1024) { "Photo exceeds the 20 MiB limit." }
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
                check(bounds.outMimeType in listOf("image/jpeg", "image/png")) { "Choose a readable JPEG or PNG photo." }
                check(bounds.outWidth in 1..8192 && bounds.outHeight in 1..8192 &&
                    bounds.outWidth.toLong() * bounds.outHeight <= 32_000_000) {
                    "Photo dimensions exceed Slate’s Android limit of 32 megapixels or 8,192 pixels per side."
                }
                if (token != epoch.get()) return@execute
                vaultOperation = true
                id = native(3, data = bytes, name = "Photo").toString(Charsets.UTF_8)
                vaultOperation = false
            } catch (e: Exception) {
                if (token == epoch.get()) error = e.message ?: "Could not import the selected photo."
            } finally {
                bytes?.fill(0)
                runOnUiThread { finishPhotoImport(uri, token, id, error, vaultOperation) }
            }
        }
    }

    private fun finishPhotoImport(uri: Uri, token: Long, id: String?, error: String?, vaultFailed: Boolean) {
        imports.active = null
        if (id != null || error != null) {
            imports.pending.removeFirst()
            releasePhoto(uri)
            if (id != null) {
                imports.imported++
            } else {
                imports.skipped++
                imports.lastError = error
            }
        }
        if (token != epoch.get()) return
        busy = false
        if (vaultFailed) {
            lock()
            status = error ?: "Vault locked. Unlock Slate to continue importing."
            return
        }
        if (id != null) ids = (ids + id).sorted()
        if (imports.pending.isNotEmpty()) {
            importPendingPhoto()
        } else {
            status = "${imports.imported} imported · ${imports.skipped} skipped" +
                (imports.lastError?.let { ". $it" } ?: ".")
            if (imports.imported > 0) clearPhoto()
        }
    }

    private fun view(id: String) {
        if (busy) return
        busy = true
        loadPhoto(id, 2560) { photo ->
            busy = false
            if (photo == null) {
                status = "Slate couldn’t display this photo. You can still open other photos."
            } else {
                clearPhoto()
                openedPhoto = photo
                openedId = id
                status = "Vault unlocked. Photos stay encrypted on this device."
            }
        }
    }

    private fun loadPhoto(id: String, maxSide: Int, disposed: AtomicBoolean? = null, loaded: (DecodedPhoto?) -> Unit) {
        val token = epoch.get()
        worker.execute {
            if (token != epoch.get() || token == failedReadEpoch || disposed?.get() == true) return@execute
            val bytes = try {
                native(5, name = id)
            } catch (e: Exception) {
                // The native vault has already locked. Skip queued reads for this session.
                failedReadEpoch = token
                runOnUiThread {
                    if (token == epoch.get()) {
                        unreadablePhotos.add(id)
                        lock()
                        status = "Slate couldn’t read a photo from the vault. Unlock to view the other photos."
                    }
                }
                return@execute
            }
            val photo = try {
                decodePhoto(bytes, maxSide)
            } catch (_: Exception) {
                null
            } finally {
                bytes.fill(0)
            }
            runOnUiThread {
                if (token == epoch.get() && disposed?.get() != true) loaded(photo)
                else photo?.wipe()
            }
        }
    }
    override fun onStart() {
        super.onStart()
        if (::root.isInitialized && !unlocked) readVaultKind()
    }
    override fun onResume() {
        super.onResume()
        resumed = true
        importPendingPhoto()
    }
    override fun onPause() {
        resumed = false
        super.onPause()
    }
    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        // Retained state keeps active work on rotation. On process death, skip
        // the in-flight item because its vault write may already have completed.
        outState.putStringArrayList(PENDING_PHOTOS, ArrayList(
            imports.pending.filterNot { it == imports.active }.map(Uri::toString)
        ))
    }
    override fun onStop() { lock(); super.onStop() }
    override fun onDestroy() {
        handler.removeCallbacks(timer)
        if (isFinishing) imports.pending.forEach(::releasePhoto)
        worker.shutdown()
        super.onDestroy()
    }
}

internal class DecodedPhoto(val bitmap: Bitmap, val width: Int, val height: Int) {
    fun wipe() {
        bitmap.eraseColor(0)
        bitmap.recycle()
    }
}

internal fun decodePhoto(bytes: ByteArray, maxSide: Int): DecodedPhoto? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (bounds.outWidth !in 1..8192 || bounds.outHeight !in 1..8192 ||
        bounds.outWidth.toLong() * bounds.outHeight > 32_000_000) return null

    val options = BitmapFactory.Options().apply {
        inMutable = true
        inSampleSize = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / inSampleSize > maxSide) inSampleSize *= 2
    }
    val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: return null
    return DecodedPhoto(bitmap, bounds.outWidth, bounds.outHeight)
}

private class WipingOutput : java.io.ByteArrayOutputStream() {
    override fun close() { buf.fill(0); reset(); super.close() }
}
