package com.etherealproject3d.slate

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong

class MainActivity : ComponentActivity() {
    private val worker = Executors.newSingleThreadExecutor()
    private val epoch = AtomicLong(0)
    private val handler = Handler(Looper.getMainLooper())
    private var unlocked by mutableStateOf(false)
    private var busy by mutableStateOf(false)
    private var pass by mutableStateOf("")
    private var recoveryInput by mutableStateOf("")
    private var recoveryOutput by mutableStateOf("")
    private var status by mutableStateOf("Vault locked. Cloud uploads and sync are disabled.")
    private var ids by mutableStateOf(emptyList<String>())
    private var bitmap by mutableStateOf<Bitmap?>(null)
    private var pendingUri: Uri? = null
    private lateinit var root: File
    private fun native(op: Int, pass: ByteArray = byteArrayOf(), device: ByteArray = byteArrayOf(),
                       data: ByteArray = byteArrayOf(), name: String = ""): ByteArray =
        CoreBridge.call(op, root.absolutePath, pass, device, data, name)
    private val picker = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            pendingUri = uri
            status = "Photo selected. Unlock your vault to import it. The original is kept."
        }
    }
    private fun clearPhoto() { bitmap?.eraseColor(0); bitmap?.recycle(); bitmap = null }
    private fun lock() {
        epoch.incrementAndGet(); unlocked = false; pass = ""; recoveryInput = ""; recoveryOutput = ""
        ids = emptyList(); clearPhoto(); status = "Vault locked."
        worker.execute { runCatching { native(6) } }
    }
    private val timer = object : Runnable {
        override fun run() {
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
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        handler.post(timer)
        setContent {
            MaterialTheme {
                Surface(Modifier.fillMaxSize()) {
                    Column(Modifier.padding(24.dp).verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("Slate", style = MaterialTheme.typography.headlineLarge)
                        Text(status)
                        if (!unlocked) {
                            OutlinedTextField(pass, { if (it.length <= 1024) pass = it },
                                label = { Text("Passphrase (12+ characters)") }, singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                if (!File(root, "vault.header").exists()) {
                                    Button(onClick = { authenticate(0) }, enabled = !busy) { Text("Create vault") }
                                } else {
                                    Button(onClick = { authenticate(1) }, enabled = !busy) { Text("Unlock") }
                                }
                            }
                            OutlinedTextField(recoveryInput, { if (it.length <= 64) recoveryInput = it },
                                label = { Text("Recovery key (if needed)") }, singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                            TextButton(onClick = { authenticate(2) }, enabled = !busy && recoveryInput.length == 64) {
                                Text("Recover with a new passphrase")
                            }
                        } else {
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Button(onClick = { picker.launch(arrayOf("image/jpeg", "image/png")) }, enabled = !busy) { Text("Import photo") }
                                OutlinedButton(onClick = { lock() }) { Text("Lock") }
                            }
                            if (recoveryOutput.isNotEmpty()) {
                                Text("Save this recovery key somewhere safe and separate. It disappears when locked.")
                                SelectionContainer { Text(recoveryOutput) }
                            }
                            bitmap?.let { Image(it.asImageBitmap(), "Unlocked photo", Modifier.fillMaxWidth().heightIn(max = 400.dp)) }
                            ids.forEachIndexed { index, id ->
                                TextButton(onClick = { view(id) }, enabled = !busy) { Text("View photo ${index + 1}") }
                            }
                        }
                        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                }
            }
        }
    }
    private fun authenticate(op: Int) {
        val token = epoch.incrementAndGet()
        val password = pass.toByteArray(Charsets.UTF_8)
        val recovery = recoveryInput.toByteArray(Charsets.UTF_8)
        pass = ""; recoveryInput = ""; busy = true
        worker.execute {
            var key: ByteArray? = null
            var result: ByteArray? = null
            try {
                check(token == epoch.get()) { "Vault locked." }
                check(op != 0 || !File(root, "vault.header").exists()) { "Vault already exists." }
                key = DeviceSecret(root).readOrCreate(op != 1, op == 2)
                result = native(op, password, key, recovery)
                if (token != epoch.get()) { native(6); return@execute }
                val listed = native(4).toString(Charsets.UTF_8).lines().filter { it.isNotEmpty() }
                val output = result.toString(Charsets.UTF_8)
                runOnUiThread {
                    if (token == epoch.get()) {
                        unlocked = true; ids = listed; recoveryOutput = output; busy = false
                        status = "Vault unlocked. Photos stay encrypted on this device."
                        pendingUri?.let { uri -> pendingUri = null; importPhoto(uri) }
                    }
                }
            } catch (e: Exception) { fail(token, e) }
            finally { password.fill(0); recovery.fill(0); key?.fill(0); result?.fill(0) }
        }
    }
    private fun importPhoto(uri: Uri) {
        val token = epoch.get(); busy = true
        worker.execute {
            var bytes: ByteArray? = null
            try {
                check(token == epoch.get()) { "Vault locked." }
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
                check(bounds.outMimeType in listOf("image/jpeg", "image/png") && bounds.outWidth in 1..8192 &&
                    bounds.outHeight in 1..8192 && bounds.outWidth.toLong() * bounds.outHeight <= 32_000_000) { "Unsupported or oversized photo." }
                check(token == epoch.get()) { "Vault locked." }
                val id = native(3, data = bytes, name = "Photo").toString(Charsets.UTF_8)
                val listed = native(4).toString(Charsets.UTF_8).lines().filter { it.isNotEmpty() }
                runOnUiThread { if (token == epoch.get()) { ids = listed; busy = false; status = "Photo encrypted. The original is kept."; view(id) } }
            } catch (e: Exception) { fail(token, e) }
            finally { bytes?.fill(0) }
        }
    }
    private fun view(id: String) {
        val token = epoch.get(); busy = true
        worker.execute {
            var bytes: ByteArray? = null
            var photo: Bitmap? = null
            try {
                check(token == epoch.get()) { "Vault locked." }
                bytes = native(5, name = id)
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
                check(bounds.outWidth in 1..8192 && bounds.outHeight in 1..8192 &&
                    bounds.outWidth.toLong() * bounds.outHeight <= 32_000_000) { "Unsupported photo dimensions." }
                val options = BitmapFactory.Options().apply {
                    inMutable = true
                    while (bounds.outWidth / inSampleSize > 1600 || bounds.outHeight / inSampleSize > 1600) inSampleSize *= 2
                }
                photo = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: error("Unable to decode this photo.")
                val ready = requireNotNull(photo); photo = null
                runOnUiThread {
                    if (token == epoch.get()) { clearPhoto(); bitmap = ready; busy = false }
                    else { ready.eraseColor(0); ready.recycle() }
                }
            } catch (e: Exception) { fail(token, e) }
            finally { bytes?.fill(0); photo?.eraseColor(0); photo?.recycle() }
        }
    }
    private fun fail(token: Long, error: Exception) {
        runCatching { native(6) }
        runOnUiThread {
            if (token == epoch.get()) { lock(); busy = false; status = error.message ?: "Vault operation failed." }
        }
    }
    override fun onStop() { lock(); busy = false; super.onStop() }
    override fun onDestroy() { handler.removeCallbacks(timer); worker.shutdown(); super.onDestroy() }
}

private class WipingOutput : java.io.ByteArrayOutputStream() {
    override fun close() { buf.fill(0); reset(); super.close() }
}
