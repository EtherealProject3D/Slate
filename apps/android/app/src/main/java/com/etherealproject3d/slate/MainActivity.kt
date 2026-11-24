package com.etherealproject3d.slate

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.WindowManager
import android.view.Choreographer
import android.view.MotionEvent
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.geometry.Offset
import kotlinx.coroutines.launch
import androidx.compose.foundation.border
import androidx.compose.foundation.Image
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import com.google.android.gms.auth.api.identity.AuthorizationRequest
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.Scope
import com.google.android.gms.common.api.ApiException
import com.google.android.gms.common.api.CommonStatusCodes
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.FutureTask
import java.util.concurrent.PriorityBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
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
    var album: String? = null
}

private data class LibraryData(
    val photos: List<String> = emptyList(),
    val trash: List<String> = emptyList(),
    val albums: List<String> = emptyList(),
    val membership: Map<String, Int> = emptyMap(),
    val identity: String = "",
    val rotations: Map<String,Int> = emptyMap(),
    val albumOrder: List<String> = emptyList(),
    val pendingRemovals: List<String> = emptyList(),
    val defaultAlbum: Int? = null,
)

private data class SmartPrepared(val folder: DriveFolder,val rows: List<DriveRecord>,val changes: List<Pair<String,ByteArray>>,val prefix: String,val plan: org.json.JSONObject)
private data class SmartResult(val library: LibraryData?,val message: String,val failed: Int,val preview: SmartPrepared? = null,val backups: List<DriveBackup>? = null,val folder: DriveFolder? = null)
private data class DuplicateCandidate(val first: String, val second: String, val exact: Boolean)
private data class PhotoFingerprint(val id: String, val exact: String, val hash: Long, val width: Int, val height: Int, val color: List<Int>)

private enum class LibraryAction { NewAlbum, DeleteAlbum, RemoveMainAlbum, Move, Delete, Restore, DeleteForever, Export, PhotoMenu }

class MainActivity : ComponentActivity() {
    private val worker = VaultWorker()
    private val driveWorker = Executors.newSingleThreadExecutor()
    private val epoch = AtomicLong(0)
    private val handler = Handler(Looper.getMainLooper())
    private var unlocked by mutableStateOf(false)
    private var busy by mutableStateOf(false)
    private var pass by mutableStateOf("")
    private var confirmation by mutableStateOf("")
    private var recovering by mutableStateOf(false)
    private var addingVault by mutableStateOf(false)
    private var kind by mutableStateOf(VaultKind.Loading)
    private var failedPins = 0
    private var retryAt = 0L
    private var retrySeconds by mutableIntStateOf(0)
    private var recoveryInput by mutableStateOf("")
    private var recoveryOutput by mutableStateOf("")
    private var status by mutableStateOf("Checking this device for a vault…")
    private var ids by mutableStateOf(emptyList<String>())
    private var library by mutableStateOf(LibraryData())
    private var page by mutableStateOf(LibraryPage.Albums)
    private var albumIndex by mutableStateOf<Int?>(null)
    private var selecting by mutableStateOf(false)
    private var selected by mutableStateOf(emptySet<String>())
    private var action by mutableStateOf<LibraryAction?>(null)
    private var actionIds by mutableStateOf(emptyList<String>())
    private var timeout by mutableIntStateOf(5)
    private var lastTouch = 0L
    private var externalFlow = false
    private var closing = false
    private var exportId: String? = null
    private var exportUri: Uri? = null
    private val screenOff = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action == Intent.ACTION_SCREEN_OFF) closeSlate()
        }
    }
    private var openedPhoto by mutableStateOf<DecodedPhoto?>(null)
    private var openedId by mutableStateOf<String?>(null)
    private var viewerFullscreen by mutableStateOf(false)
    private var driveClient: SlateDrive? = null
    private var driveAccount by mutableStateOf<DriveAccount?>(null)
    private var driveDestination by mutableStateOf<DriveDestination?>(null)
    private var driveFolders by mutableStateOf(emptyList<DriveFolder>())
    private var driveBackups by mutableStateOf(emptyList<DriveBackup>())
    private var driveReady by mutableStateOf(false)
    private var galleryListView by mutableStateOf(false)
    private var galleryHidden by mutableStateOf(false)
    private var galleryTileSize by mutableStateOf(150f)
    private var legacyLinkOptions by mutableStateOf(false)
    private var vaultWizard by mutableStateOf<String?>(null)
    private var vaultWizardPin by mutableStateOf("")
    private data class VaultApprovalRequest(val host: String, val id: String, val code: String, val bytes: ByteArray)
    private var vaultApprovalRequests by mutableStateOf<List<VaultApprovalRequest>>(emptyList())
    private var vaultInitialBackupRequest by mutableStateOf<VaultApprovalRequest?>(null)
    private var nextVaultApprovalPoll = 0L
    private var duplicatePairs by mutableStateOf<List<DuplicateCandidate>?>(null)
    private var duplicateAt by mutableStateOf(0)
    private var duplicateDelete by mutableStateOf<String?>(null)
    private val duplicateCancel = AtomicBoolean(false)
    private var duplicateScanning by mutableStateOf(false)
    private var backupViewOptions by mutableStateOf(false)
    private var backupMissingOnly by mutableStateOf(false)
    private var confirmBackupRestore by mutableStateOf(false)
    private var cleanupOnly by mutableStateOf(false)
    private var cleanupReady by mutableStateOf(false)
    private var cleanupStates by mutableStateOf<Map<String,String>>(emptyMap())
    private var duplicateCleanupShortcut by mutableStateOf(false)
    private var cloudComparison by mutableStateOf("Not checked yet.")
    private var manualOrder by mutableStateOf(false)
    private var draggedPhotoId by mutableStateOf<String?>(null)
    private var syncPreview by mutableStateOf<SmartPrepared?>(null)
    private var syncMode by mutableStateOf("sync")
    private var moreSyncOptions by mutableStateOf(false)
    private var retrySync by mutableStateOf(false)
    private var libraryTransfer by mutableStateOf(false)
    private var cancelLibraryTransfer by mutableStateOf(false)
    private var driveNeedsSignIn by mutableStateOf(false)
    private var driveVaultFolder by mutableStateOf<DriveFolder?>(null)
    private var vaultLabel by mutableStateOf("")
    private var backupListView by mutableStateOf(false)
    private var backupHidden by mutableStateOf(false)
    private var backupTileSize by mutableStateOf(160f)
    private var localLinkPin by mutableStateOf("")
    private var managingBackups by mutableStateOf(false)
    private var selectedBackups by mutableStateOf(emptySet<String>())
    private var confirmBackupDelete by mutableStateOf(false)
    private val backupPreviewEpoch = AtomicLong()
    private var backupPreviewVersion by mutableIntStateOf(0)
    private var driveRestoreStatus by mutableStateOf<String?>(null)
    private var restoreSource by mutableStateOf<Uri?>(null)
    private var restoreRequest by mutableStateOf<List<DriveBackup>?>(null)
    private var restoredSourceIds by mutableStateOf(emptySet<String>())
    private var driveConnectionError by mutableStateOf<String?>(null)
    private var driveRefreshPending = false
    private var linkQr by mutableStateOf<String?>(null)
    private var linkRelay by mutableStateOf<String?>(null)
    private var linkCode by mutableStateOf<String?>(null)
    private var linkRequest: ByteArray? = null
    private var linkApproval: ByteArray? = null
    private var joining by mutableStateOf(false)
    private var linkPinPrompt by mutableStateOf(false)
    private var pendingJoinQr: String? = null
    private var linkFolder: String? = null
    private var nextLinkPoll = 0L
    private val neighborPreviews = mutableStateMapOf<String, DecodedPhoto>()
    private val neighborRequests = mutableMapOf<String, AtomicBoolean>()
    private var detailRequest: AtomicBoolean? = null
    private val retiredPhotos = mutableSetOf<DecodedPhoto>()
    private val unreadablePhotos = mutableSetOf<String>()
    private var failedReadEpoch = -1L // Accessed only on the worker.
    private val imports by viewModels<PhotoImports>()
    private var resumed = false
    private lateinit var root: File
    private fun native(op: Int, pass: ByteArray = byteArrayOf(), device: ByteArray = byteArrayOf(),
                       data: ByteArray = byteArrayOf(), name: String = ""): ByteArray =
        CoreBridge.call(op, root.absolutePath, pass, device, data, name)
    private val picker = registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(MAX_IMPORT_BATCH)) { uris ->
        externalFlow = false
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
    private val exportJpeg = registerForActivityResult(ActivityResultContracts.CreateDocument("image/jpeg"), ::queueExport)
    private val exportPng = registerForActivityResult(ActivityResultContracts.CreateDocument("image/png"), ::queueExport)
    private val windowsHeaderPicker = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        externalFlow = false
        if (uri != null) {
            restoreSource = uri
            driveRestoreStatus = "Windows vault header selected. Enter its recovery key when you restore."
        }
    }
    private val googleConsent = registerForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { result ->
        externalFlow = false
        if (closing) return@registerForActivityResult
        busy = false
        val data = result.data
        if (data == null) {
            showDriveError("Google closed the account picker without granting Drive access. Check the Android OAuth client and test-user settings, then try again.")
        } else if (data.hasExtra(ActivityResultContracts.StartIntentSenderForResult.EXTRA_SEND_INTENT_EXCEPTION)) {
            showDriveError("Android couldn’t open Google’s consent screen. Update Google Play services and try again.")
        } else {
            runCatching { Identity.getAuthorizationClient(this).getAuthorizationResultFromIntent(data).accessToken }
                .onSuccess(::acceptDriveToken).onFailure(::driveAuthorizationFailed)
        }
    }

    private fun connectDrive() {
        if (busy) return
        busy = true
        driveConnectionError = null
        driveNeedsSignIn = false
        val token = epoch.get()
        val request = AuthorizationRequest.builder().setRequestedScopes(listOf(Scope("https://www.googleapis.com/auth/drive.file"))).build()
        Identity.getAuthorizationClient(this).authorize(request).addOnSuccessListener { result ->
            if (token != epoch.get() || closing) return@addOnSuccessListener
            busy = false
            val resolution = result.pendingIntent
            if (result.hasResolution() && resolution != null) {
                externalFlow = true
                googleConsent.launch(IntentSenderRequest.Builder(resolution.intentSender).build())
            } else acceptDriveToken(result.accessToken)
        }.addOnFailureListener { error ->
            if (token == epoch.get() && !closing) {
                busy = false
                driveAuthorizationFailed(error)
            }
        }
    }

    private fun showDriveError(message: String) {
        driveConnectionError = message
        status = message
    }

    private fun driveAuthorizationFailed(error: Throwable) {
        driveNeedsSignIn = true
        val code = (error as? ApiException)?.statusCode
        val message = when (code) {
            CommonStatusCodes.DEVELOPER_ERROR -> "Google rejected Slate Tablet’s OAuth registration. Verify the Android package name and signing SHA-1 in Google Cloud."
            CommonStatusCodes.NETWORK_ERROR -> "Google couldn’t reach its authorization service. Check the tablet’s connection and try again."
            CommonStatusCodes.SIGN_IN_REQUIRED -> "Sign in to Google on this tablet, then try connecting again."
            CommonStatusCodes.CANCELED -> "Google ended authorization without granting access. Check the Android OAuth client and test-user settings."
            else -> "Google couldn’t authorize Drive access. Check Google Play services and the Android OAuth registration."
        }
        showDriveError(if (code == null) message else "$message (Google code $code)")
    }

    private fun acceptDriveToken(token: String?) {
        if (token.isNullOrBlank()) { showDriveError("Google returned no Drive access. Try connecting again."); return }
        driveConnectionError = null
        driveClient?.cancel()
        driveClient = SlateDrive(token)
        driveReady = false
        driveBackups = emptyList()
        driveRefreshPending = true
        status = if (unlocked) "Connecting to Google Drive…" else "Unlock Slate to finish connecting to Google Drive."
        finishDriveConnection()
    }

    private fun finishDriveConnection() {
        if ((!unlocked && !joining) || !resumed || busy || !driveRefreshPending) return
        driveRefreshPending = false
        refreshDrive()
    }

    private fun refreshDrive() {
        val saved = driveDestination
        driveOperation({ client, token ->
            val account = client.account()
            runOnUiThread { if (token == epoch.get()) { driveAccount = account; driveNeedsSignIn = false } }
            val folders = client.folders()
            var folder = saved?.takeIf { it.account.id == account.id }?.folder
                ?.let { savedFolder -> folders.firstOrNull { it.id == savedFolder.id } }
            if (folder == null && (saved == null || saved.account.id != account.id)) {
                folder = folders.singleOrNull()
                if (folder == null && folders.isEmpty() && unlocked) folder = client.createFolder()
            }
            val scoped = if (unlocked && folder != null) client.vaultFolder(folder, driveVaultCall(token) { native(47).toString(Charsets.UTF_8) }) else null
            Triple(Triple(account, if (folder != null) (folders + folder).distinctBy { it.id } else folders, scoped?.let { client.backups(it) }), scoped, folder)
        }) { (result, scoped, parent) ->
            val (account, folders, backups) = result
            if (parent != null) {
                driveDestination = DriveDestination(account, parent)
                getPreferences(MODE_PRIVATE).edit().putString("driveAccountId", account.id).putString("driveAccountLabel", account.label).putString("driveFolderId", parent.id).putString("driveFolderName", parent.name).apply()
            }
            driveVaultFolder = scoped
            driveAccount = account
            driveFolders = folders
            driveReady = backups != null
            driveBackups = backups.orEmpty()
            if (managingBackups) {
                selectedBackups = selectedBackups.intersect(driveBackups.map { it.fileId }.toSet())
                backupPreviewVersion++
            }
            status = if (driveReady) "Connected to Google Drive. Backups refreshed." else if (!unlocked) "Google Drive connected. Create or connect a vault to continue." else "Google account connected. Choose the backup folder below."
            if (managingBackups && cleanupOnly && driveReady) loadCleanupCandidates()
            if (pendingJoinQr != null) startJoin()
        }
    }

    private fun chooseDriveFolder(folder: DriveFolder?) {
        val account = driveAccount ?: return
        driveOperation({ client, token ->
            val destination = folder ?: client.createFolder()
            val scoped = client.vaultFolder(destination, driveVaultCall(token) { native(47).toString(Charsets.UTF_8) })
            Triple(destination, client.backups(scoped), scoped)
        }) { (destination, backups, scoped) ->
            driveVaultFolder = scoped
            driveDestination = DriveDestination(account, destination)
            getPreferences(MODE_PRIVATE).edit().putString("driveAccountId", account.id).putString("driveAccountLabel", account.label)
                .putString("driveFolderId", destination.id).putString("driveFolderName", destination.name).apply()
            driveFolders = (driveFolders + destination).distinctBy { it.id }
            driveReady = true
            driveBackups = backups
            status = "Backup folder selected."
        }
    }

    private fun backupPhotos(photoIds: List<String>) {
        val folder = driveVaultFolder ?: return
        if (!driveReady || photoIds.isEmpty()) return
        driveOperation({ client, token ->
            val backups = client.backups(folder).groupBy { it.photoId }.toMutableMap()
            var completed = 0
            for (id in photoIds) {
                val ciphertext = driveVaultCall(token) { native(23, name = id) }
                val copy = client.upload(folder, id, ciphertext, backups[id].orEmpty())
                backups[id] = listOf(copy)
                completed++
            }
            completed to backups.values.flatten()
        }) { (count, backups) ->
            driveBackups = backups
            status = "$count encrypted ${if (count == 1) "backup verified" else "backups verified"}."
        }
    }

    private fun restoreDriveBackups(backups: List<DriveBackup>, windowsKey: String? = null) {
        if (backups.isEmpty() || busy || !driveReady) return
        val source = restoreSource.takeIf { windowsKey != null }
        driveRestoreStatus = "Starting restore for ${backups.size} ${if (backups.size == 1) "backup" else "backups"}…"
        driveOperation({ client, token ->
            val recovery = windowsKey?.toByteArray(Charsets.US_ASCII) ?: byteArrayOf()
            try {
                val header = source?.let(::readWindowsHeader) ?: byteArrayOf()
                if(source==null) checkCleanupCloudCurrent(client,token,driveVaultFolder ?: error("Choose a backup folder."))
                if (source != null) check(driveVaultCall(token) { native(25, pass = recovery, device = header).first() == 1.toByte() }) {
                    "This recovery key does not open the selected Windows vault header."
                }
                val results = IntArray(5)
                val restoredIds = mutableSetOf<String>()
                var firstError: String? = null
                for ((index, backup) in backups.withIndex()) {
                    check(token == epoch.get()) { "Slate locked during restore." }
                    runOnUiThread {
                        if (token == epoch.get()) {lastTouch=SystemClock.elapsedRealtime();driveRestoreStatus = "Restoring ${index + 1} of ${backups.size}…"}
                    }
                    val result = runCatching {
                        val ciphertext = client.download(backup)
                        driveVaultCall(token) {
                            if(header.isEmpty()) native(95,data=ciphertext,name=backup.photoId).first().toInt() else native(24, pass = recovery, device = header, data = ciphertext, name = backup.photoId).first().toInt()
                        }
                    }.getOrElse { error ->
                        if (firstError == null) firstError = error.cause?.message ?: error.message
                        4
                    }
                    results[result]++
                    if (result in 0..1) restoredIds.add(backup.photoId)
                }
                RestoreSummary(driveVaultCall(token) { readLibrary() }, results, restoredIds, firstError)
            } finally { recovery.fill(0) }
        }, failed = { driveRestoreStatus = it }) { (data, results, restoredIds, firstError) ->
            applyLibrary(data)
            restoredSourceIds = restoredSourceIds + restoredIds
            selectedBackups=emptySet()
            driveRestoreStatus = buildString {
                append("${results[1]} restored")
                if (results[0] > 0) append(" · ${results[0]} already present")
                if (results[2] > 0) append(" · ${results[2]} from another vault")
                if (results[3] > 0) append(" · ${results[3]} could not be authenticated")
                if (results[4] > 0) append(" · ${results[4]} failed")
                if (results[2] > 0 && source == null) append(". To restore Windows backups, choose the Windows vault header below.")
                if (firstError != null) append(". $firstError")
            }
        }
    }

    private data class RestoreSummary(val library: LibraryData, val counts: IntArray, val restored: Set<String>, val error: String?)

    private fun readWindowsHeader(uri: Uri): ByteArray {
        val header = ByteArray(184)
        val input = contentResolver.openInputStream(uri) ?: error("Could not open the Windows vault header.")
        input.use {
            var offset = 0
            while (offset < header.size) {
                val count = it.read(header, offset, header.size - offset)
                check(count > 0) { "Choose the Windows vault.header file." }
                offset += count
            }
            check(it.read() == -1) { "Choose the Windows vault.header file." }
        }
        return header
    }

    private fun <T> driveVaultCall(token: Long, action: () -> T): T {
        val task = FutureTask<T> {
            check(token == epoch.get()) { "Slate locked during the Drive operation." }
            action()
        }
        worker.execute { task.run() }
        return task.get()
    }

    private fun <T> driveOperation(operation: (SlateDrive, Long) -> T, failed: (String) -> Unit = {}, completed: (T) -> Unit) {
        val client = driveClient ?: return
        if (busy || (!unlocked && !joining)) return
        busy = true
        val hadVault = unlocked
        val token = epoch.get()
        driveWorker.execute {
            if (token != epoch.get()) return@execute
            val result = runCatching { operation(client, token) }
            var repaired: LibraryData? = null
            var repairFinished = true
            if (result.isFailure && hadVault && token == epoch.get()) {
                repairFinished = runCatching {
                    repaired = driveVaultCall(token) {
                        native(45)
                        if (native(7).firstOrNull() == 1.toByte()) readLibrary() else null
                    }
                }.isSuccess
            }
            runOnUiThread {
                if (token != epoch.get()) return@runOnUiThread
                busy = false
                if (libraryTransfer) {
                    libraryTransfer = false
                    if (cancelLibraryTransfer) {
                        cancelLibraryTransfer = false
                        driveClient = client.freshConnection()
                        repaired?.let(::applyLibrary)
                        if (!repairFinished) { lock(); status = "Unlock Slate to finish applying the interrupted sync."; return@runOnUiThread }
                        status = "Transfer canceled. Tap Sync now to resume; photos already downloaded are kept."
                        return@runOnUiThread
                    }
                }
                if (!repairFinished) { lock(); status = "Unlock Slate to finish applying the interrupted sync."; return@runOnUiThread }
                repaired?.let(::applyLibrary)
                result.onSuccess(completed).onFailure {
                    status = it.cause?.message ?: it.message ?: "The Drive operation could not finish."
                    if (status.contains("access expired", true) || status.contains("Sign in", true)) {
                        driveNeedsSignIn = true; driveClient?.cancel(); driveClient = null; driveAccount = null; driveReady = false
                    }
                    failed(status)
                }
            }
        }
    }

    private fun linkDevice() {
        val folder = driveDestination?.folder ?: return
        if (!driveReady) { status = "Connect Google Drive and choose a folder first."; return }
        libraryOperation("Scan this QR on the new device. It expires in five minutes.") {
            val qr = native(27).toString(Charsets.UTF_8)
            runOnUiThread {
                joining = false
                linkRelay = qr.removePrefix("slate-link-v1:").take(32)
                linkQr = "$qr|${folder.id}"
                linkCode = null
                linkRequest = null
            }
        }
    }

    private fun scanDeviceLink() {
        if (busy) return
        externalFlow = true
        GmsBarcodeScanning.getClient(this).startScan().addOnSuccessListener { barcode ->
            externalFlow = false
            val qr = barcode.rawValue.orEmpty()
            val parts = qr.split('|')
            if (parts.size != 2 || !parts[0].startsWith("slate-link-v1:") || !Regex("[A-Za-z0-9_-]{1,256}").matches(parts[1])) {
                status = "This QR is not a Slate device invitation."
                return@addOnSuccessListener
            }
            pendingJoinQr = parts[0]
            linkFolder = parts[1]
            joining = true
            page = LibraryPage.Drive
            status = "Connect the same Google account as the device showing the QR."
            connectDrive()
        }.addOnCanceledListener { externalFlow = false; status = "QR scan canceled." }
            .addOnFailureListener { externalFlow = false; status = "Google’s QR scanner could not start. Check Google Play services." }
    }

    private fun startJoin() {
        val qr = pendingJoinQr ?: return
        pendingJoinQr = null
        driveOperation({ _, token -> driveVaultCall(token) { native(28, name = qr) } }) { packet ->
            val first = packet.indexOf(10)
            check(first >= 0)
            val second = packet.drop(first + 1).indexOf(10.toByte()).let { if (it < 0) -1 else it + first + 1 }
            check(second > first)
            linkRelay = packet.copyOfRange(0, first).toString(Charsets.UTF_8)
            linkCode = packet.copyOfRange(first + 1, second).toString(Charsets.UTF_8)
            linkRequest = packet.copyOfRange(second + 1, packet.size)
            publishJoinRequest()
        }
    }

    private fun publishJoinRequest() {
        val relay = linkRelay ?: return
        val request = linkRequest ?: return
        driveOperation({ client, _ -> client.putRecord("slate-link-$relay-request", request) }) {
            status = "Compare code $linkCode on the other device and approve the link."
        }
    }

    private fun pollLink() {
        val relay = linkRelay ?: return
        if (busy || linkPinPrompt || driveClient == null || (!unlocked && !joining)) return
        val receiveApproval = joining
        val name = "slate-link-$relay-${if (receiveApproval) "approval" else "request"}"
        driveOperation({ client, token ->
            val records = client.records(name).filter { it.name == name }
            check(records.map { it.checksum }.distinct().size <= 1) { "Conflicting link requests. Cancel and scan a fresh QR." }
            val data = records.firstOrNull()?.let { client.record(it, 1024) }
            val code = if (data != null && !receiveApproval) driveVaultCall(token) { native(29, data = data).toString(Charsets.UTF_8) } else null
            data to code
        }) { (data, code) ->
            if (data != null) {
                if (receiveApproval) linkApproval = data else { linkRequest = data; linkCode = code }
                linkPinPrompt = true
            }
        }
    }

    private fun confirmLink(pin: String) {
        val relay = linkRelay ?: return
        val receiver = joining
        val raw = if (receiver) linkApproval else linkRequest
        if (raw == null) return
        val folder = linkFolder
        driveOperation({ client, token ->
            if (receiver) client.folder(folder ?: error("The device link has no Drive destination."))
            val packet = driveVaultCall(token) {
                val factor = DeviceSecret(root).readOrCreate(true)
                val credential = pin.toByteArray()
                try {
                    val result = native(if (receiver) 31 else 30, pass = credential, device = factor, data = raw, name = if (receiver) localLinkPin else "")
                    result
                }
                finally { factor.fill(0); credential.fill(0) }
            }
            check(!receiver || !packet.contentEquals("PIN_CONFLICT".toByteArray())) {
                "That device PIN already opens another vault. Choose an unused device PIN when connecting again."
            }
            if (!receiver) client.putRecord("slate-link-$relay-approval", packet)
            val data = driveVaultCall(token) { readLibrary() }
            val parent = if (receiver) client.folder(folder ?: error("Missing vault destination.")) else driveDestination?.folder ?: error("Connect Google Drive first.")
            val scoped = client.vaultFolder(parent, driveVaultCall(token) { native(47).toString(Charsets.UTF_8) })
            Triple(data, scoped, client.backups(scoped))
        }, failed = { error ->
            joining = false
            pendingJoinQr = null
            localLinkPin = ""
            linkPinPrompt = false
            linkRelay = null
            linkQr = null
            linkApproval = null
            linkRequest = null
            status = "$error Start a new device invitation and scan again."
        }) { (data, scoped, backups) ->
            linkPinPrompt = false
            linkRelay = null
            linkQr = null
            linkApproval = null
            linkRequest = null
            if (receiver) {
                joining = false
                kind = VaultKind.Pin
                unlocked = true
                lastTouch = SystemClock.elapsedRealtime()
                val account = driveAccount
                if (folder != null && account != null) {
                    val destination = DriveFolder(folder, "Slate Vault")
                    driveDestination = DriveDestination(account, destination)
                    getPreferences(MODE_PRIVATE).edit().putString("driveAccountId", account.id).putString("driveAccountLabel", account.label)
                        .putString("driveFolderId", folder).putString("driveFolderName", "Slate Vault").apply()
                    driveReady = true
                }
            }
            applyLibrary(data)
            driveVaultFolder = scoped
            driveBackups = backups
            driveReady = true
            localLinkPin = ""
            status = "Vault connected. Tap Download changes to get its photos. Other PIN vaults stay separate."
        }
    }

    private fun org.json.JSONObject.ids(key:String): List<String> = getJSONArray(key).let { array -> (0 until array.length()).map {array.getString(it)} }
    private fun describePlan(plan:org.json.JSONObject):String {
        val up=plan.ids("upload_photos").size;val down=plan.ids("download_photos").size;val records=plan.ids("upload_records").size;val incoming=plan.getInt("download_records")
        if(up==0 && down==0 && records==0 && incoming==0 && plan.ids("missing_photos").isEmpty() && plan.ids("conflicts").isEmpty()) return "Everything is backed up and up to date."
        return "Upload $up photos and $records library changes. Download $down photos and $incoming library changes. ${plan.ids("missing_photos").size} unavailable photos; ${plan.ids("conflicts").size} conflicts."
    }
    private fun prepareSmart(client:SlateDrive,token:Long):SmartPrepared {
        val parent=driveDestination?.folder ?: error("Choose a backup destination first.")
        val vault=driveVaultCall(token){native(33).toString(Charsets.UTF_8)}
        val prefix="slate-sync-$vault-change-"
        val namespace=driveVaultCall(token){native(47).toString(Charsets.UTF_8)}
        val folder=client.vaultFolder(parent,namespace)
        // One-time compatibility conversion is retained; regular sync never scans the legacy folder.
        if(client.records("slate-migration-v1",folder).none {it.name=="slate-migration-v1"}) {
            for(record in client.records("slate-",parent).filter {it.name.startsWith(prefix)}) client.putRecord(record.name,client.record(record,1024),folder)
            for(backup in client.backups(parent)) {
                val bytes=client.download(backup)
                if(driveVaultCall(token){native(48,name=backup.photoId,data=bytes).firstOrNull()==1.toByte()}) client.putRecord("${backup.photoId}.vobj",bytes,folder)
            }
            client.putRecord("slate-migration-v1","complete".toByteArray(),folder)
        }
        val local=driveVaultCall(token){native(34).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty).toSet()}
        val rows=client.inventory(folder)
        val records=rows.filter {it.name.startsWith(prefix)}.groupBy {it.name.removePrefix(prefix)}.mapValues {(_,copies)->check(copies.map{it.checksum}.distinct().size==1){"Conflicting library records."};copies.first()}
        val photos=rows.filter {it.name.endsWith(".vobj")}.groupBy {it.name.removeSuffix(".vobj")}.mapValues {(_,copies)->check(copies.map{it.checksum}.distinct().size==1){"Conflicting cloud photo copies. Review Manage backups."};copies.first().checksum}
        val changes=records.filterKeys {it !in local}.map {(id,row)->id to client.record(row,1024)}
        val input=org.json.JSONObject().put("remote_ids",org.json.JSONArray(records.keys.toList())).put("photos",org.json.JSONObject(photos)).put("changes",org.json.JSONArray(changes.map {(_,bytes)->org.json.JSONArray(bytes.map{it.toInt() and 255})}))
        val needed=driveVaultCall(token){native(83).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty)}
        for((index,batch) in needed.chunked(8).withIndex()) {
            runOnUiThread {if(token==epoch.get()){lastTouch=SystemClock.elapsedRealtime();status="Verifying new or changed files: ${minOf((index+1)*8,needed.size)} of ${needed.size}…"}}
            check(!cancelLibraryTransfer){"Transfer canceled."}
            driveVaultCall(token){native(84,data=batch.joinToString("\n").toByteArray())}
        }
        val plan=org.json.JSONObject(driveVaultCall(token){native(82,data=input.toString().toByteArray()).toString(Charsets.UTF_8)})
        return SmartPrepared(folder,rows,changes,prefix,plan)
    }
    private fun previewSmartSync(mode:String) {
        if(busy || !unlocked || !driveReady) return
        libraryTransfer=true;cancelLibraryTransfer=false
        syncMode=mode;status="Checking changes; reusing verified backups…"
        driveOperation({client,token->prepareSmart(client,token)}) { preview ->syncPreview=preview;cloudComparison=describePlan(preview.plan);status=cloudComparison}
    }
    private fun syncLibrary(upload:Boolean=false) {runSmartSync(if(upload)"upload" else "download")}
    private fun runSmartSync(mode:String,prepared:SmartPrepared?=null) {
        if(busy || !unlocked || !driveReady) return
        libraryTransfer=true;cancelLibraryTransfer=false;status="Checking changes…"
        driveOperation({client,token->
            val preview=prepared ?: prepareSmart(client,token)
            if(prepared!=null && client.inventory(preview.folder)!=preview.rows) {
                val updated=prepareSmart(client,token)
                return@driveOperation SmartResult(null,"Cloud contents changed. Review the updated preview.",0,updated)
            }
            val plan=preview.plan;check(plan.ids("conflicts").isEmpty()){ "Some backups conflict with this device. Run Full verification before syncing." }
            val upload=mode!="download";val download=mode!="upload";var uploaded=0;var downloaded=0;var failed=0
            fun recordFailure(error:Throwable) {if(token!=epoch.get() || cancelLibraryTransfer || error.message.orEmpty().contains("access expired",true)) throw error;failed++}
            if(download) {
                for((id,blob) in preview.changes) driveVaultCall(token){check(native(36,data=blob).toString(Charsets.UTF_8)==id){"Invalid library record."}}
                driveVaultCall(token){native(44)}
            }
            val records=plan.ids("upload_records")
            if(upload) for((index,id) in records.withIndex()) {
                transferProgress(token,"Uploading library change ${index+1} of ${records.size}…")
                client.putRecord("${preview.prefix}$id",driveVaultCall(token){native(35,name=id)},preview.folder,knownMissing=true)
            }
            val uploads=plan.ids("upload_photos")
            if(upload) for((index,id) in uploads.withIndex()) {
                transferProgress(token,"Uploading photo ${index+1} of ${uploads.size}…")
                runCatching {client.upload(preview.folder,id,driveVaultCall(token){native(38,name=id)},emptyList())}.onSuccess{uploaded++}.onFailure(::recordFailure)
            }
            val downloads=plan.ids("download_photos")
            if(download) for((index,id) in downloads.withIndex()) {
                transferProgress(token,"Downloading photo ${index+1} of ${downloads.size}…")
                runCatching {
                    val copy=preview.rows.first {it.name=="$id.vobj"}
                    val bytes=client.record(copy)
                    driveVaultCall(token){native(41,name=id,data=bytes)}
                }.onSuccess{downloaded++}.onFailure(::recordFailure)
            }
            check(token==epoch.get() && !cancelLibraryTransfer){"Sync canceled."}
            transferProgress(token,"Finishing library changes…")
            val data=driveVaultCall(token){if(download) native(39);readLibrary()}
            val unavailable=plan.ids("missing_photos").size
            SmartResult(data,"Finished: $uploaded photos uploaded, $downloaded downloaded; $failed failed; $unavailable unavailable. Successful items won’t be repeated.",failed+unavailable,backups=client.backups(preview.folder),folder=preview.folder)
        },failed={retrySync=true;cloudComparison=it}) {report->
            report.library?.let(::applyLibrary)
            report.backups?.let {driveBackups=it};report.folder?.let {driveVaultFolder=it}
            if(report.library!=null && report.failed==0) {
                val stamp=java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.SHORT,java.text.DateFormat.SHORT).format(java.util.Date())
                val preferences=getPreferences(MODE_PRIVATE).edit()
                if(mode!="download") preferences.putString("$vaultLabel-upload",stamp)
                if(mode!="upload") preferences.putString("$vaultLabel-download",stamp)
                preferences.apply()
            }
            retrySync=report.failed>0;status=report.message;cloudComparison=report.message
            if(report.preview!=null){syncMode=mode;syncPreview=report.preview}
        }
    }
    private fun fullVerification() {
        if(busy || !unlocked || !driveReady) return
        val folder=driveVaultFolder ?: return
        libraryTransfer=true;cancelLibraryTransfer=false;status="Full verification: authenticating local files…"
        driveOperation({client,token->
            driveVaultCall(token){native(81,name="journal")}
            val local=driveVaultCall(token){native(40).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty)}
            for((index,id) in local.withIndex()){transferProgress(token,"Full verification: local photo ${index+1} of ${local.size}…");driveVaultCall(token){native(81,name=id)}}
            val files=client.inventory(folder).filter{it.name.endsWith(".vobj")};var failed=0
            for((index,file) in files.withIndex()) {
                transferProgress(token,"Full verification: cloud photo ${index+1} of ${files.size}…")
                runCatching {val blob=client.record(file);check(driveVaultCall(token){native(48,name=file.name.removeSuffix(".vobj"),data=blob).firstOrNull()==1.toByte()}){"Backup authentication failed."}}.onFailure {if(token!=epoch.get() || cancelLibraryTransfer) throw it;failed++}
            }
            "Full verification finished: ${files.size} cloud photos checked; $failed failed."
        }) {status=it;cloudComparison=it}
    }
    private fun removeQueuedBackups() {
        if(busy || !unlocked || library.pendingRemovals.isEmpty()) return
        val folder=driveVaultFolder
        if(driveClient==null || folder==null) {status="Local copies deleted. ${library.pendingRemovals.size} Drive removals saved; connect in Cloud & Vaults and retry.";return}
        driveOperation({client,token->
            val queued=driveVaultCall(token){native(91).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty)}
            val data=driveVaultCall(token){readLibrary()}
            val protected=queued.filter{it in data.photos}
            if(protected.isNotEmpty()) driveVaultCall(token){native(92,data=protected.joinToString("\n").toByteArray())}
            val ids=queued-protected.toSet();val eligible=readCleanupStates(token)
            check(ids.all{eligible[it]=="deleted"}){"Finish permanently deleting the selected Trash photos and downloading cloud changes, then retry Drive removal. The requests are saved."}
            checkCleanupCloudCurrent(client,token,folder)
            val prefix="slate-sync-${data.identity}-change-"
            val removals=driveVaultCall(token){native(93).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty)}
            for(id in removals) {
                check(token==epoch.get()){"Slate locked during Drive removal."}
                client.putRecord("$prefix$id",driveVaultCall(token){native(35,name=id)},folder)
            }
            val files=client.inventory(folder);val backups=client.backups(folder).groupBy{it.photoId};var removed=0
            for((index,id) in ids.withIndex()) {
                check(token==epoch.get()){"Slate locked during Drive removal."}
                driveVaultCall(token){native(68)}
                runOnUiThread {if(token==epoch.get()){lastTouch=SystemClock.elapsedRealtime();status="Removing selected Drive backup ${index+1} of ${ids.size}…"}}
                runCatching {
                    val copies=backups[id].orEmpty()
                    check(copies.isNotEmpty() || files.none{it.name=="$id.vobj"}){"Ambiguous cloud copies; review Manage backups."}
                    for(copy in copies) client.trashBackup(folder,copy)
                    driveVaultCall(token){native(92,data=id.toByteArray())}
                }.onSuccess{removed++}
            }
            driveVaultCall(token){readLibrary()} to removed
        }) {(data,removed)->applyLibrary(data);status="$removed cloud copies removed/already absent; ${data.pendingRemovals.size} pending. Retry pending removals in Cloud & Vaults."}
    }

    private fun transferProgress(token: Long, message: String) {
        check(token == epoch.get()) { "Slate locked during the transfer." }
        check(!cancelLibraryTransfer) { "Transfer canceled." }
        runOnUiThread {
            if (token == epoch.get() && libraryTransfer && !cancelLibraryTransfer) {
                lastTouch = SystemClock.elapsedRealtime()
                status = message
            }
        }
        driveVaultCall(token) { native(68) }
    }

    private fun cancelTransfer() {
        if (!libraryTransfer || cancelLibraryTransfer) return
        cancelLibraryTransfer = true
        status = "Canceling transfer…"
        driveClient?.cancel()
    }

    private fun rotatePhoto(clockwise: Boolean) {
        val id = openedId ?: return
        libraryOperation("Rotation saved. Upload local changes to share it.", refreshViewer = true) {
            native(70, name = id, data = byteArrayOf(if (clockwise) 1 else 0))
        }
    }

    private fun readLibrary(purgeTrash: Boolean = false): LibraryData {
        if (purgeTrash) native(21)
        val photos = native(74, name = "all").toString(Charsets.UTF_8).lineSequence().filter(String::isNotEmpty).toList()
        val trash = native(15).toString(Charsets.UTF_8).lineSequence().filter(String::isNotEmpty).toList()
        val albums = mutableListOf<String>()
        val membership = mutableMapOf<String, Int>()
        var defaultAlbum:Int?=null
        val raw = native(11)
        try {
            for (line in raw.toString(Charsets.UTF_8).lineSequence()) {
                val fields = line.split('\t', limit = 3)
                if (fields.size == 2 && fields[0] == "D") defaultAlbum=fields[1].toInt()
                if (fields.size == 2 && fields[0] == "A") albums.add(fields[1])
                if (fields.size == 3 && fields[0] == "P") membership[fields[1]] = fields[2].toInt()
            }
        } finally { raw.fill(0) }
        val identity = native(33).toString(Charsets.UTF_8)
        val rotations = native(71).toString(Charsets.UTF_8).lineSequence().filter(String::isNotEmpty).associate { line ->
            val fields = line.split('\t'); fields[0] to fields[1].toInt()
        }
        val albumOrder = native(74, name = "album").toString(Charsets.UTF_8).lines().filter(String::isNotEmpty)
        return LibraryData(photos, trash, albums, membership, identity, rotations, albumOrder, native(91).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty),defaultAlbum)
    }

    private fun applyLibrary(data: LibraryData) {
        if (data.identity.isNotEmpty()) {
            if (vaultLabel != data.identity.take(8)) { driveBackups = emptyList(); driveVaultFolder = null; driveReady = false; cloudComparison = "Not checked yet." }
            vaultLabel = data.identity.take(8)
        }
        library = data
        if(albumIndex==-1 && data.defaultAlbum!=null) albumIndex=data.defaultAlbum
        ids = when (page) {
            LibraryPage.Trash -> data.trash
            LibraryPage.Albums -> data.albumOrder.filter { data.membership[it] == albumIndex?.takeIf { index -> index >= 0 } }
            else -> data.photos
        }
    }

    private fun navigate(target: LibraryPage) {
        if (busy || joining) return
        page = target
        if (target == LibraryPage.Drive) { if (driveClient == null) connectDrive() else refreshDrive() }
        managingBackups = false
        cleanupOnly=false; backupMissingOnly=false; cleanupReady=false; cleanupStates=emptyMap()
        selectedBackups = emptySet()
        backupPreviewEpoch.incrementAndGet()
        albumIndex = null
        clearPhoto()
        selecting = false
        selected = emptySet()
        action = null
        applyLibrary(library)
    }

    private fun libraryOperation(message: String, refreshViewer: Boolean = false, after: () -> Unit = {}, operation: () -> Unit) {
        if (busy) return
        busy = true
        val token = epoch.get()
        worker.execute {
            if (token != epoch.get()) return@execute
            val result = runCatching { operation(); readLibrary() }
            val active = result.isSuccess || runCatching { native(7).firstOrNull() == 1.toByte() }.getOrDefault(false)
            runOnUiThread {
                if (token != epoch.get()) return@runOnUiThread
                busy = false
                if (!active) lock()
                result.onSuccess { data ->
                    applyLibrary(data)
                    val currentPhoto = openedId
                    if (currentPhoto != null && currentPhoto !in ids) clearPhoto()
                    else if (refreshViewer && currentPhoto != null) {
                        neighborPreviews.values.forEach(::retirePhoto); neighborPreviews.clear()
                        view(currentPhoto)
                    }
                    selected = emptySet()
                    selecting = false
                    status = message
                    after()
                }.onFailure { status = it.message ?: "The vault operation could not finish." }
            }
        }
    }

    private fun startExport(id: String) {
        if (busy) return
        busy = true
        val token = epoch.get()
        worker.execute {
            if (token != epoch.get()) return@execute
            val result = runCatching {
                val bytes = native(5, name = id)
                try { bytes.firstOrNull() == 0x89.toByte() } finally { bytes.fill(0) }
            }
            runOnUiThread {
                if (token != epoch.get()) return@runOnUiThread
                busy = false
                result.onSuccess { png ->
                    exportId = id
                    externalFlow = true
                    if (png) exportPng.launch("Slate photo.png") else exportJpeg.launch("Slate photo.jpg")
                }.onFailure { lock(); status = "Slate couldn’t read the original photo." }
            }
        }
    }

    private fun queueExport(uri: Uri?) {
        externalFlow = false
        if (uri == null || exportId == null) {
            exportId = null
            return
        }
        exportUri = uri
        status = "Unlock Slate to export the original."
        finishExport()
    }

    private fun finishExport() {
        if (!resumed || !unlocked || busy) return
        val id = exportId ?: return
        val uri = exportUri ?: return
        exportId = null
        exportUri = null
        busy = true
        val token = epoch.get()
        worker.execute {
            if (token != epoch.get()) return@execute
            val result = runCatching {
                val bytes = native(5, name = id)
                try {
                    val stream = contentResolver.openOutputStream(uri, "wt") ?: error("Could not open the export destination.")
                    stream.use { output ->
                        for (start in bytes.indices step 65_536) {
                            check(token == epoch.get()) { "Slate closed during export." }
                            output.write(bytes, start, minOf(65_536, bytes.size - start))
                        }
                    }
                } finally { bytes.fill(0) }
            }
            if (result.isFailure) runCatching { android.provider.DocumentsContract.deleteDocument(contentResolver, uri) }
            runOnUiThread {
                if (token == epoch.get()) {
                    busy = false
                    status = if (result.isSuccess) "Original photo exported." else "Slate couldn’t finish exporting the photo."
                }
            }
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
        detailRequest?.set(true)
        detailRequest = null
        neighborRequests.values.forEach { it.set(true) }
        neighborRequests.clear()
        neighborPreviews.values.forEach { it.wipe() }
        neighborPreviews.clear()
        retiredPhotos.forEach { it.wipe() }
        retiredPhotos.clear()
        openedPhoto?.wipe()
        openedPhoto = null
        openedId = null
        viewerFullscreen = false
    }
    private fun lock() {
        epoch.incrementAndGet(); unlocked = false
        pass = ""; confirmation = ""; recovering = false; addingVault = false; recoveryInput = ""; recoveryOutput = ""
        ids = emptyList(); library = LibraryData(); selected = emptySet(); selecting = false; action = null; actionIds = emptyList()
        duplicateCancel.set(true); duplicateScanning = false; duplicatePairs = null; duplicateDelete = null; draggedPhotoId = null; manualOrder = false
        cloudComparison = "Not checked yet."
        cleanupOnly=false; backupMissingOnly=false; cleanupReady=false; cleanupStates=emptyMap(); duplicateCleanupShortcut=false
        clearPhoto(); busy = false
        libraryTransfer = false; cancelLibraryTransfer = false
        syncPreview=null; moreSyncOptions=false; retrySync=false
        localLinkPin = ""
        vaultWizard = null; vaultWizardPin = ""; vaultApprovalRequests = emptyList(); vaultInitialBackupRequest = null
        vaultLabel = ""
        driveVaultFolder = null
        runCatching { driveClient?.cancel() }
        driveClient = null
        driveAccount = null
        driveFolders = emptyList()
        driveBackups = emptyList()
        driveReady = false
        driveRefreshPending = false
        restoreRequest = null
        managingBackups = false
        cleanupOnly=false; backupMissingOnly=false; cleanupReady=false; cleanupStates=emptyMap()
        selectedBackups = emptySet()
        confirmBackupDelete = false; confirmBackupRestore=false
        backupPreviewEpoch.incrementAndGet()
        linkQr = null
        linkRelay = null
        linkRequest = null
        linkApproval = null
        linkPinPrompt = false
        if (!externalFlow) { joining = false; pendingJoinQr = null }
        status = if (imports.pending.isEmpty()) "Vault locked." else pendingImportMessage()
        worker.execute { runCatching { native(6) } }
    }
    private val timer = object : Runnable {
        override fun run() {
            retrySeconds = ((retryAt - SystemClock.elapsedRealtime() + 999) / 1000).toInt().coerceAtLeast(0)
            if (vaultWizard in listOf("waiting", "initializing") && resumed && !closing) lastTouch = SystemClock.elapsedRealtime()
            if (unlocked && timeout > 0 && SystemClock.elapsedRealtime() - lastTouch >= timeout * 60_000L) lock()
            importPendingPhoto()
            finishDriveConnection()
            val now = SystemClock.elapsedRealtime()
            if (now >= nextLinkPoll && linkRelay != null) { nextLinkPoll = now + 3000; pollLink() }
            if (vaultWizard in listOf("waiting", "initializing") && now >= nextVaultApprovalPoll && !busy) {
                nextVaultApprovalPoll = now + 3000
                if (unlocked) worker.execute { runCatching { native(68) } }
                if (vaultWizard == "initializing") pollInitialBackupReady() else pollVaultApproval()
            }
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
        getPreferences(MODE_PRIVATE).let { prefs ->
            galleryListView = prefs.getBoolean("galleryList", false)
            galleryHidden = prefs.getBoolean("galleryHidden", false)
            galleryTileSize = prefs.getFloat("galleryTileSize", 150f).coerceIn(112f, 280f)
            backupListView = prefs.getBoolean("backupList", false)
            backupHidden = prefs.getBoolean("backupHidden", false)
            backupTileSize = prefs.getFloat("backupTileSize", 160f).coerceIn(112f, 280f)
        }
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
        timeout = getPreferences(MODE_PRIVATE).getInt("autoLockMinutes", 5)
        val preferences = getPreferences(MODE_PRIVATE)
        val accountId = preferences.getString("driveAccountId", null)
        val folderId = preferences.getString("driveFolderId", null)
        if (accountId != null && folderId != null) {
            driveDestination = DriveDestination(DriveAccount(accountId, preferences.getString("driveAccountLabel", null) ?: "Google account"),
                DriveFolder(folderId, preferences.getString("driveFolderName", null) ?: "Slate Vault"))
        }
        val savedRetry = getPreferences(MODE_PRIVATE).getLong("pinRetryAt", 0)
        val now = SystemClock.elapsedRealtime()
        retryAt = savedRetry.coerceAtMost(now + 30_000)
        failedPins = getPreferences(MODE_PRIVATE).getInt("failedPins", 0)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        ContextCompat.registerReceiver(this, screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), ContextCompat.RECEIVER_EXPORTED)
        enterFullscreen()
        handler.post(timer)
        setContent {
            MaterialTheme(colorScheme = SlateColors) {
                Surface(Modifier.fillMaxSize()) {
                    if (unlocked || (joining && driveAccount != null)) {
                        LibraryLayout(page, ::navigate, ::lock, viewerFullscreen) { Library() }
                    } else {
                        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).padding(20.dp),
                            contentAlignment = Alignment.Center) {
                            Column(Modifier.widthIn(max = 400.dp).verticalScroll(rememberScrollState()),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                if (kind != VaultKind.Pin || recovering || addingVault) Text(status)
                                if (kind in listOf(VaultKind.New, VaultKind.Pin, VaultKind.Passphrase)) {
                                    UnlockForm()
                                } else if (kind == VaultKind.Unavailable) {
                                    Button(onClick = { readVaultKind() }) { Text("Check vault again") }
                                }
                                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                                if (!busy) TextButton(onClick = { joining = true; page = LibraryPage.Drive; if (driveClient == null) connectDrive() }) { Text("Google Drive / Vault management") }
                            }
                        }
                    }
                }
            }
        }
    }

    @Composable
    private fun ColumnScope.Library() {
        if (duplicatePairs != null) { DuplicateReview(); return }
        val album = albumIndex
        val inTrash = page == LibraryPage.Trash
        val inAlbums = page == LibraryPage.Albums && album == null
        val photo = openedPhoto
        val photoId = openedId
        val title = if (page == LibraryPage.Albums && album != null) library.albums.getOrNull(album) ?: "Main Album" else page.label
        BackHandler(enabled = photo == null && (selecting || !inAlbums)) {
            if (!busy) {
                if (selecting) { selecting = false; selected = emptySet() }
                else navigate(LibraryPage.Albums)
            }
        }
        if (!viewerFullscreen) Text(title, style = MaterialTheme.typography.headlineMedium)
        if (!viewerFullscreen && !(page == LibraryPage.Drive && driveConnectionError == status)) {
            Text(status, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (!viewerFullscreen && recoveryOutput.isNotEmpty()) {
            Text("Save your recovery key somewhere safe and separate.")
            SelectionContainer { Text(recoveryOutput) }
            TextButton(onClick = { recoveryOutput = "" }) { Text("Hide recovery key") }
        }
        if (photo != null && photoId != null) {
            BackHandler { if (viewerFullscreen) viewerFullscreen = false else if (!busy) clearPhoto() }
            val index = ids.indexOf(photoId)
            val previous = ids.getOrNull(index - 1)
            val next = ids.getOrNull(index + 1)
            LaunchedEffect(previous, next) { prefetchNeighbors(listOfNotNull(previous, next)) }
            PhotoViewer(photoId, photo, index, ids.size, busy, Modifier.weight(1f),
                previous = previous?.let { neighborPreviews[it] }, next = next?.let { neighborPreviews[it] },
                onBack = ::clearPhoto,
                onBrowse = { step -> ids.getOrNull(index + step)?.let(::view) ?: false },
                onActions = { openAction(LibraryAction.PhotoMenu, listOf(photoId)) },
                onRotate = ::rotatePhoto, fullscreen = viewerFullscreen, onFullscreen = { viewerFullscreen = !viewerFullscreen })
        } else if (page == LibraryPage.Drive) {
            DrivePanel()
        } else if (page == LibraryPage.Settings) {
            OutlinedCard(Modifier.widthIn(max = 520.dp).fillMaxWidth()) {
                Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("Security", style = MaterialTheme.typography.titleLarge)
                    Text("Automatic lock")
                    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (minutes in listOf(1, 5, 15, 0)) {
                            FilterChip(selected = timeout == minutes, enabled = !busy,
                                onClick = {
                                    timeout = minutes
                                    getPreferences(MODE_PRIVATE).edit().putInt("autoLockMinutes", minutes).apply()
                                    libraryOperation("Security settings saved.") { native(20, name = minutes.toString()) }
                                }, label = { Text(if (minutes == 0) "Off" else "$minutes min") })
                        }
                    }
                    HorizontalDivider()
                    Text("Lock and close when you leave Slate or lock the screen.")
                    OutlinedButton(enabled = !busy, onClick = { page = LibraryPage.Drive }) { Text("Link a device / Sync") }
                    if (kind == VaultKind.Pin) OutlinedButton(enabled = !busy, onClick = {
                        lock()
                        addingVault = true
                        status = "Choose a different PIN for the new vault."
                    }) { Text("Create another vault") }
                }
            }
        } else {
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!inTrash) {
                    Button(enabled = !busy && imports.pending.isEmpty(), onClick = {
                        imports.album = if (page == LibraryPage.Albums && album != null) library.albums.getOrNull(album) else null
                        externalFlow = true
                        picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                    }) { Text("+ Add photos") }
                }
                if (inAlbums) {
                    OutlinedButton(onClick = { openAction(LibraryAction.NewAlbum) }, enabled = !busy) { Text("New album") }
                } else {
                    if (album != null) OutlinedButton(onClick = { navigate(LibraryPage.Albums) }, enabled = !busy) { Text("Back to albums") }
                    if(album==-1 && library.albums.isNotEmpty()) OutlinedButton(onClick={openAction(LibraryAction.RemoveMainAlbum)},enabled=!busy){Text("Remove Main Album")}
                    if (album != null && album >= 0 && ids.isEmpty()) {
                        OutlinedButton(onClick = { openAction(LibraryAction.DeleteAlbum) }, enabled = !busy) { Text("Delete album") }
                    }
                    if (ids.isNotEmpty()) OutlinedButton(enabled = !busy, onClick = {
                        selecting = !selecting
                        selected = emptySet()
                    }) { Text(if (selecting) "Cancel selection" else "Select photos") }
                    if (selected.isNotEmpty()) {
                        if (driveReady && !inTrash) OutlinedButton(onClick = { backupPhotos(selected.toList()) }, enabled = !busy) { Text("Back up selected") }
                        OutlinedButton(onClick = { openAction(if (inTrash) LibraryAction.Restore else LibraryAction.Move, selected.toList()) }, enabled = !busy) {
                            Text(if (inTrash) "Restore" else "Move to album")
                        }
                        OutlinedButton(onClick = { openAction(if (inTrash) LibraryAction.DeleteForever else LibraryAction.Delete, selected.toList()) }, enabled = !busy) {
                            Text(if (inTrash) "Delete forever" else "Delete")
                        }
                    }
                }
            }
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!inTrash) OutlinedButton(onClick = ::scanDuplicates, enabled = !busy) { Text("Find duplicates") }
                OutlinedButton(onClick = { galleryListView = !galleryListView; saveGalleryView() }, enabled = !busy) { Text(if (galleryListView) "Grid view" else "List view") }
                OutlinedButton(onClick = { galleryHidden = !galleryHidden; saveGalleryView() }, enabled = !busy) { Text(if (galleryHidden) "Show thumbnails" else "Hide thumbnails") }
            }
            if (!inAlbums && !inTrash && ids.isNotEmpty()) {
                OutlinedButton(onClick = { manualOrder = !manualOrder }, enabled = !busy) { Text(if (manualOrder) "Done ordering" else "Reorder photos") }
                if (manualOrder) Text("Long-press and drag a photo to change its position. Upload local changes to share the order.")
            }
            if (!galleryListView) Slider(value = galleryTileSize, onValueChange = { galleryTileSize = it }, valueRange = 112f..280f, onValueChangeFinished = ::saveGalleryView)
            if (inAlbums || ids.isNotEmpty()) {
                val gridState = rememberLazyGridState()
                val dragScope = rememberCoroutineScope()
                var dragPoint by remember { mutableStateOf(Offset.Zero) }
                val dragModifier = if (manualOrder && !inAlbums && !inTrash && !busy) Modifier.pointerInput(manualOrder, inAlbums, inTrash) {
                    detectDragGesturesAfterLongPress(
                        onDragStart = { point ->
                            dragPoint = point
                            draggedPhotoId = gridState.layoutInfo.visibleItemsInfo.firstOrNull { item -> point.x >= item.offset.x && point.x < item.offset.x + item.size.width && point.y >= item.offset.y && point.y < item.offset.y + item.size.height }?.key as? String
                        },
                        onDrag = { change, amount ->
                            change.consume(); dragPoint += amount
                            val source = draggedPhotoId
                            val target = gridState.layoutInfo.visibleItemsInfo.firstOrNull { item -> dragPoint.x >= item.offset.x && dragPoint.x < item.offset.x + item.size.width && dragPoint.y >= item.offset.y && dragPoint.y < item.offset.y + item.size.height }?.key as? String
                            if (source != null && target != null && source != target) {
                                val rows = ids.toMutableList(); val to = rows.indexOf(target)
                                if (rows.remove(source) && to >= 0) { rows.add(to.coerceAtMost(rows.size), source); ids = rows }
                            }
                            val bottom = gridState.layoutInfo.viewportEndOffset
                            if (dragPoint.y < 80 || dragPoint.y > bottom - 80) dragScope.launch { gridState.scrollBy(if (dragPoint.y < 80) -32f else 32f) }
                        },
                        onDragEnd = {
                            val source = draggedPhotoId; draggedPhotoId = null
                            if (source != null) {
                                val before = ids.getOrNull(ids.indexOf(source)+1).orEmpty()
                                libraryOperation("Photo order saved. Upload local changes to share it.") { native(72, name = source, data = "${if (page == LibraryPage.Photos) "all" else "album"}\n$before".toByteArray()) }
                            }
                        },
                        onDragCancel = { draggedPhotoId = null; applyLibrary(library) }
                    )
                } else Modifier
                LazyVerticalGrid(state = gridState, columns = if (galleryListView) GridCells.Fixed(1) else GridCells.Adaptive(galleryTileSize.dp), modifier = Modifier.weight(1f).then(dragModifier),
                    horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    if (inAlbums) {
                        items(library.albums.size + if(library.defaultAlbum==null) 1 else 0) { position ->
                            val index = position - if(library.defaultAlbum==null) 1 else 0
                            val name = library.albums.getOrNull(index) ?: "Main Album"
                            val photos = library.photos.filter { library.membership[it] == index.takeIf { it >= 0 } }
                            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                if (photos.isNotEmpty()) PhotoTile(photos.first(), if (galleryListView) "$name · ${photos.size} photos" else name, { openAlbum(index) })
                                else OutlinedCard(onClick = { openAlbum(index) }, enabled = !busy, modifier = if (galleryListView) Modifier.fillMaxWidth().height(64.dp) else Modifier.aspectRatio(1f)) {
                                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Text(if (galleryListView) "$name · Empty album" else "Empty album") }
                                }
                                if (!galleryListView) {
                                    Text(if(index==library.defaultAlbum) "$name · Default" else name, style = MaterialTheme.typography.titleMedium)
                                    Text(if (photos.size == 1) "1 photo" else "${photos.size} photos", style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                    } else itemsIndexed(ids, key = { _, id -> id }) { index, id ->
                        PhotoTile(id, "Photo ${index + 1}", onClick = {
                            if (selecting) selected = if (id in selected) selected - id else selected + id
                            else view(id)
                        }, onLongClick = { openAction(LibraryAction.PhotoMenu, listOf(id)) })
                    }
                }
            } else {
                Text(if (inTrash) "Trash is empty." else "No photos yet.")
            }
        }
        if (busy && photo == null) LinearProgressIndicator(Modifier.fillMaxWidth())
        action?.let { LibraryDialog(it, inTrash) }
    }

    @Composable
    private fun ColumnScope.DrivePanel() {
        restoreRequest?.let { backups ->
            var key by remember { mutableStateOf("") }
            AlertDialog(onDismissRequest = { restoreRequest = null }, title = { Text("Restore Windows backups") },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("Enter the 64-character recovery key saved when you set up your Windows vault.")
                        OutlinedTextField(value = key, onValueChange = { value ->
                            key = value.filterNot(Char::isWhitespace).take(64)
                        }, label = { Text("Windows recovery key") }, singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                    }
                }, confirmButton = {
                    TextButton(enabled = key.length == 64, onClick = {
                        val recovery = key
                        key = ""
                        restoreRequest = null
                        restoreDriveBackups(backups, recovery)
                    }) { Text("Restore") }
                }, dismissButton = { TextButton(onClick = { restoreRequest = null }) { Text("Cancel") } })
        }
        if (managingBackups) { ManageBackups(); return }
        VaultManagementWizard()
        syncPreview?.let { preview -> AlertDialog(onDismissRequest={syncPreview=null},title={Text("Review sync")},text={Text(describePlan(preview.plan))},confirmButton={TextButton(onClick={syncPreview=null;runSmartSync(syncMode,preview)},enabled=!busy){Text(if(syncMode=="sync")"Start sync" else if(syncMode=="upload")"Upload only" else "Download only")}},dismissButton={TextButton(onClick={syncPreview=null}){Text("Cancel")}}) }
        val saved = driveDestination
        val account = driveAccount
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(when { driveNeedsSignIn -> "Needs sign-in"; driveClient != null && account != null -> "Connected"; busy -> "Checking connection…"; else -> "Not connected" }, style = MaterialTheme.typography.titleLarge)
                    account?.let { Text(it.label) }
                    driveConnectionError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (driveClient == null || driveNeedsSignIn) Button(onClick = ::connectDrive, enabled = !busy) { Text(if (driveNeedsSignIn) "Sign in to Google" else "Connect Google Drive") }
                        else TextButton(onClick = ::connectDrive, enabled = !busy) { Text("Refresh access") }
                        if (account != null) OutlinedButton(onClick = ::refreshDrive, enabled = !busy) { Text("Check connection") }
                    }
                }
            }

            if (driveClient != null && (legacyLinkOptions || linkRelay != null)) {
                OutlinedCard(Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("Connect this vault to another device", style = MaterialTheme.typography.titleLarge)
                    Text("Open the vault you want to share, then Add another device. On the new device choose Connect existing vault and scan its QR. Compare the six-digit code. You can choose an unused device PIN without changing the source PIN or combining vaults.")
                        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedButton(onClick = ::linkDevice, enabled = unlocked && driveReady && !busy && linkRelay == null) { Text("Add another device") }
                            OutlinedButton(onClick = ::scanDeviceLink, enabled = !busy && linkRelay == null) { Text("Connect existing vault") }
                        }
                        linkQr?.let { qr ->
                            val image = remember(qr) {
                                val matrix = QRCodeWriter().encode(qr, BarcodeFormat.QR_CODE, 360, 360)
                                Bitmap.createBitmap(360, 360, Bitmap.Config.ARGB_8888).apply {
                                    setPixels(IntArray(360 * 360) { offset -> if (matrix[offset % 360, offset / 360]) android.graphics.Color.BLACK else android.graphics.Color.WHITE },
                                        0, 360, 0, 0, 360, 360)
                                }
                            }
                            DisposableEffect(image) { onDispose { image.eraseColor(0); image.recycle() } }
                            Image(image.asImageBitmap(), "Scan this Slate device link", Modifier.sizeIn(maxWidth = 300.dp, maxHeight = 300.dp).aspectRatio(1f))
                            TextButton(onClick = {
                                val clipboard = getSystemService(android.content.ClipboardManager::class.java)
                                val clip = android.content.ClipData.newPlainText("Slate device invitation", qr)
                                if (android.os.Build.VERSION.SDK_INT >= 33) clip.description.extras = android.os.PersistableBundle().apply {
                                    putBoolean(android.content.ClipDescription.EXTRA_IS_SENSITIVE, true)
                                }
                                clipboard.setPrimaryClip(clip)
                                status = "Invitation copied. On Windows, paste it into Link devices before it expires."
                            }) { Text("Copy invitation for Windows") }
                        }
                        linkCode?.let { Text("Confirmation code · $it", style = MaterialTheme.typography.titleLarge) }
                        if (linkRelay != null) TextButton(onClick = {
                            worker.execute { runCatching { native(32) } }
                            linkRelay = null; linkQr = null; linkPinPrompt = false; joining = false
                        }, enabled = !busy) { Text("Cancel link") }
                    }
                }
            }
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Vault management", style = MaterialTheme.typography.titleLarge)
                    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(onClick = { vaultWizardPin = ""; vaultWizard = "options" }, enabled = !busy) { Text("Create new vault") }
                        OutlinedButton(onClick = { vaultWizard = "delete" }, enabled = unlocked && !busy) { Text("Delete current vault") }
                    }
                    Text("Vault management affects this device. Backups are managed separately below.")
                    TextButton(onClick = { legacyLinkOptions = !legacyLinkOptions }) { Text("Other device-link options") }
                }
            }
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Backups", style = MaterialTheme.typography.titleLarge)
                    Text("Upload local changes sends this device’s edits to Drive. Download cloud changes brings other devices’ edits here, including albums, order, rotation, and Trash.")
                    Text("Use Sync now for everyday uploads and downloads. Browse cloud backups to inspect, restore, or remove selected copies.")
                    OutlinedButton(onClick = ::checkCloudChanges, enabled = !busy && unlocked && driveReady) { Text("Check backup status") }
                    Text(cloudComparison)
                    if (libraryTransfer) {
                        LinearProgressIndicator(Modifier.fillMaxWidth())
                        Text(status)
                        OutlinedButton(onClick = ::cancelTransfer, enabled = !cancelLibraryTransfer) { Text(if (cancelLibraryTransfer) "Canceling…" else "Cancel transfer") }
                    }
                    Text(if (unlocked) "Vault $vaultLabel · Private backup subfolder" else "Create or connect a vault to use backups.")
                    Text("Sync now previews both directions before you confirm. More options provides one-way transfers and full verification.")
                    if (moreSyncOptions) {
                        Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                            OutlinedButton(onClick={previewSmartSync("upload")},enabled=!busy && driveReady) {Text("Upload only")}
                            OutlinedButton(onClick={previewSmartSync("download")},enabled=!busy && driveReady) {Text("Download only")}
                            OutlinedButton(onClick=::fullVerification,enabled=!busy && driveReady) {Text("Full verification")}
                        }
                    }
                    if (library.pendingRemovals.isNotEmpty()) OutlinedButton(onClick=::removeQueuedBackups,enabled=!busy) {Text("Retry Drive removal (${library.pendingRemovals.size})")}
                    val savedTimes = getPreferences(MODE_PRIVATE)
                    Text("Last upload: ${savedTimes.getString("$vaultLabel-upload", "Never on this device")}\nLast download: ${savedTimes.getString("$vaultLabel-download", "Never on this device")}")
                    driveConnectionError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                    if (saved != null) Text("Saved destination · ${saved.account.label} / ${saved.folder.name}")
                    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (driveReady) Button(onClick={previewSmartSync("sync")},enabled=!busy) { Text("Sync now") }
                        OutlinedButton(onClick={moreSyncOptions=!moreSyncOptions},enabled=!busy) { Text("More options") }
                        if (retrySync) OutlinedButton(onClick={runSmartSync("sync")},enabled=!busy && driveReady) { Text("Retry failed items") }
                        if(driveReady) OutlinedButton(onClick=::openCloudBrowser,enabled=!busy){Text("Browse cloud backups")}
                    }
                }
            }
            if (account != null && (driveDestination == null || (unlocked && !driveReady) || legacyLinkOptions)) {
                Text("Backup destination", style = MaterialTheme.typography.titleMedium)
                driveFolders.forEach { folder ->
                    val current = driveReady && folder.id == saved?.folder?.id
                    OutlinedButton(onClick = { chooseDriveFolder(folder) }, enabled = !busy && !current) {
                        Text(if (current) "${folder.name} · Selected" else "${folder.name} · ${folder.id.takeLast(6)}")
                    }
                }
                if (driveFolders.isEmpty()) Button(onClick = { chooseDriveFolder(null) }, enabled = !busy) { Text("Create Slate Vault folder") }
            }
        }
        if (linkPinPrompt) {
            var pin by remember { mutableStateOf("") }
            AlertDialog(onDismissRequest = { linkPinPrompt = false }, title = { Text(if (joining) "Open linked vault" else "Approve new device") },
                text = { Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Check that code $linkCode matches on both devices, then enter this vault’s PIN.")
                    if (joining) {
                        Text("This connects one vault. To add another, scan a fresh invitation from that vault.")
                        OutlinedTextField(localLinkPin, { if (it.length <= 4 && it.all { digit -> digit in '0'..'9' }) localLinkPin = it }, label = { Text("Device PIN (optional)") }, singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword), visualTransformation = PasswordVisualTransformation(), supportingText = { Text("Leave blank to use the source PIN. Choose an unused PIN to keep existing vaults separate.") })
                    }
                    OutlinedTextField(pin, { if (it.length <= 4 && it.all { digit -> digit in '0'..'9' }) pin = it }, label = { Text("Source vault PIN") },
                        singleLine = true, visualTransformation = PasswordVisualTransformation(),
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword))
                } }, confirmButton = {
                    TextButton(enabled = pin.length == 4 && (!joining || localLinkPin.isEmpty() || localLinkPin.length == 4) && !busy, onClick = { val credential = pin; pin = ""; confirmLink(credential) }) { Text("Confirm") }
                }, dismissButton = { TextButton(onClick = { linkPinPrompt = false }) { Text("Cancel") } })
        }
    }

    private fun startVaultFromBackup() {
        val credential = vaultWizardPin.toByteArray()
        vaultWizardPin = ""
        driveOperation({ client, token ->
            val descriptors = try { client.records("slate-device-").take(8).map { client.record(it, 1024) }.filter { it.size == 32 } } catch (error: Throwable) { credential.fill(0); throw error }
            if (descriptors.isEmpty()) credential.fill(0)
            check(descriptors.isNotEmpty()) { "Open Slate on Windows, unlock a vault, and open Google Drive first. Then try again." }
            val raw = try { driveVaultCall(token) { native(61, pass = credential, name = descriptors.joinToString("\n") { bytes -> bytes.joinToString("") { "%02x".format(it) } }) } } finally { credential.fill(0) }
            val requests = raw.toString(Charsets.UTF_8).lineSequence().filter(String::isNotBlank).map { row ->
                val parts = row.split(' ')
                check(parts.size == 4)
                VaultApprovalRequest(parts[0], parts[1], parts[2], parts[3].chunked(2).map { it.toInt(16).toByte() }.toByteArray())
            }.toList()
            for (request in requests) client.putRecord("slate-request-${request.host}-${request.id}", request.bytes)
            requests
        }, failed = { credential.fill(0); vaultWizard = "pin" }) { requests ->
            vaultApprovalRequests = requests; vaultWizard = "waiting"; nextVaultApprovalPoll = 0
            status = "Approve the matching code in Google Drive on Windows. The first download starts automatically."
        }
    }
    private fun pollVaultApproval() {
        if (vaultApprovalRequests.isEmpty() || driveClient == null) return
        val requests = vaultApprovalRequests
        driveOperation({ client, token ->
            var matched: Pair<VaultApprovalRequest, ByteArray>? = null
            for (request in requests) {
                val denial = "slate-denial-${request.host}-${request.id}"
                check(client.records(denial).none { it.name == denial }) { "Windows did not approve this request. Check the vault PIN and try again." }
                val name = "slate-approval-${request.host}-${request.id}"
                val copies = client.records(name).filter { it.name == name }
                check(copies.map { it.checksum }.distinct().size <= 1) { "Conflicting approval records. Cancel and try again." }
                copies.firstOrNull()?.let { matched = request to client.record(it, 1024) }
                if (matched != null) break
            }
            val match = matched ?: return@driveOperation null
            val parentId = driveVaultCall(token) {
                val factor = DeviceSecret(root).readOrCreate(true)
                try {
                    val parent = native(62, device = factor, data = match.second, name = "${match.first.host} ${match.first.id}").toString(Charsets.UTF_8)
                    if (parent != "PIN_CONFLICT") native(20, name = timeout.toString())
                    parent
                } finally { factor.fill(0) }
            }
            check(parentId != "PIN_CONFLICT") { "That PIN already opens a different vault on this device. Delete the unwanted empty vault first, then try again. Your other vaults were kept." }
            Triple(driveVaultCall(token) { readLibrary() }, parentId, match.first)
        }, failed = { vaultWizard = "pin"; vaultApprovalRequests = emptyList(); worker.execute { runCatching { native(63) } } }) { result ->
            if (result != null) {
                val (data, parentId, request) = result
                val parent = DriveFolder(parentId, "Slate Vault")
                unlocked = true; joining = false; kind = VaultKind.Pin; addingVault = false; lastTouch = SystemClock.elapsedRealtime()
                applyLibrary(data)
                val account = driveAccount ?: return@driveOperation
                driveDestination = DriveDestination(account, parent)
                getPreferences(MODE_PRIVATE).edit().putString("driveAccountId", account.id).putString("driveAccountLabel", account.label).putString("driveFolderId", parent.id).putString("driveFolderName", parent.name).apply()
                driveVaultFolder = null; driveReady = true; driveBackups = emptyList()
                vaultInitialBackupRequest = request
                vaultWizard = "initializing"; vaultApprovalRequests = emptyList(); nextVaultApprovalPoll = 0
                status = "Vault connected. Waiting for Windows to finish preparing the first backup…"
            }
        }
    }
    private fun pollInitialBackupReady() {
        val request = vaultInitialBackupRequest ?: return
        driveOperation({ client, _ ->
            val name = "slate-ready-${request.host}-${request.id}"
            client.records(name).any { it.name == name }
        }) { ready ->
            if (ready) {
                syncLibrary()
                if (libraryTransfer) { vaultWizard = null; vaultInitialBackupRequest = null }
                else status = "Backup ready. Finish the current photo action; the first download will retry automatically."
            }
        }
    }
    private fun deleteDeviceVault() {
        if (busy || !unlocked) return
        busy = true
        val token = epoch.get()
        worker.execute {
            val result = runCatching { native(64); native(8).firstOrNull()?.toInt() ?: 0 }
            runOnUiThread {
                if (token != epoch.get()) return@runOnUiThread
                busy = false
                result.onSuccess { value ->
                    clearPhoto(); ids = emptyList(); selected = emptySet(); library = LibraryData(); selecting = false; action = null
                    unlocked = false; joining = true; kind = when(value) { 2 -> VaultKind.Pin; 1 -> VaultKind.Passphrase; else -> VaultKind.New }
                    driveVaultFolder = null; driveReady = false; driveBackups = emptyList(); vaultLabel = ""; vaultWizard = null
                    page = LibraryPage.Drive; status = "Vault deleted from this device. Other vaults and Google Drive backups were kept."
                }.onFailure { lock(); status = it.message ?: "The vault could not be removed." }
            }
        }
    }
    @Composable
    private fun VaultManagementWizard() {
        val step = vaultWizard ?: return
        AlertDialog(onDismissRequest = { if (!busy) { vaultWizard = null; vaultWizardPin = ""; vaultApprovalRequests = emptyList(); worker.execute { runCatching { native(63) } } } },
            title = { Text(when(step) { "options" -> "Create new vault"; "pin" -> "Vault from backup"; "delete" -> "Delete current vault?"; else -> "Approve on Windows" }) },
            text = { Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                when(step) {
                    "options" -> {
                        Button(onClick = { vaultWizard = null; lock(); addingVault = true; status = "Choose and confirm a PIN for the new empty vault." }, enabled = !busy) { Text("Create new empty vault") }
                        OutlinedButton(onClick = { vaultWizard = "pin" }, enabled = !busy && driveClient != null && driveAccount != null) { Text("Create vault from backup") }
                        if (driveClient == null) Text("Connect Google Drive to create a vault from backup.")
                    }
                    "pin" -> {
                        Text("Enter that vault’s Windows PIN. Keep Slate open in Google Drive on Windows, then approve the matching code there. Photos will download automatically.")
                        OutlinedTextField(vaultWizardPin, { if (it.length <= 4 && it.all { ch -> ch in '0'..'9' }) vaultWizardPin = it }, label = { Text("Vault PIN") }, singleLine = true, visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword))
                    }
                    "delete" -> Text("Delete this vault and ${library.photos.size + library.trash.size} photos from this device? Other local vaults, Windows vaults, and Drive backups stay intact.")
                    "waiting", "initializing" -> {
                        Text(if (step == "waiting") "Compare the code on Windows and approve there. Keep this window open." else "Connected. Windows is preparing the backup; photos download automatically when it finishes. Keep both apps open.")
                        vaultApprovalRequests.forEach { Text(it.code, style = MaterialTheme.typography.headlineMedium) }
                        if (step == "initializing") vaultInitialBackupRequest?.let { Text(it.code, style = MaterialTheme.typography.headlineMedium) }
                        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                }
                if (step != "options") Text(status)
            } }, confirmButton = {
                if (step == "pin") TextButton(enabled = !busy && vaultWizardPin.length == 4 && driveClient != null, onClick = ::startVaultFromBackup) { Text("Connect vault") }
                if (step == "delete") TextButton(enabled = !busy, onClick = ::deleteDeviceVault) { Text("Delete from this device") }
            }, dismissButton = { TextButton(enabled = !busy, onClick = { vaultWizard = null; vaultWizardPin = ""; vaultApprovalRequests = emptyList(); worker.execute { runCatching { native(63) } } }) { Text("Cancel") } })
    }

    private fun checkCloudChanges() {
        val parent = driveDestination?.folder ?: return
        cloudComparison = "Checking local and cloud changes…"
        driveOperation({ client, token ->
            val vault = driveVaultCall(token) { native(33).toString(Charsets.UTF_8) }
            val namespace = driveVaultCall(token) { native(47).toString(Charsets.UTF_8) }
            val folder = client.vaultFolder(parent, namespace)
            val local = driveVaultCall(token) { native(34).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty).toSet() }
            val prefix = "slate-sync-$vault-change-"
            val remote = client.records(prefix, folder).map { it.name.removePrefix(prefix) }.toSet()
            val uploads = (local - remote).size; val downloads = (remote - local).size
            val backups = client.backups(folder).map { it.photoId }.toSet()
            val photos = driveVaultCall(token) { readLibrary().let { it.photos.count { id -> id !in backups } } }
            val label = when { (uploads > 0 || photos > 0) && downloads > 0 -> "Changes on both devices"; uploads > 0 || photos > 0 -> "Upload needed"; downloads > 0 -> "Download needed"; else -> "Up to date" }
            "$label · $uploads local changes · $downloads cloud changes · $photos photos need backup"
        }, failed = { cloudComparison = "Couldn’t check: $it" }) { cloudComparison = it; status = it }
    }

    private fun scanDuplicates() {
        if (busy || !unlocked) return
        duplicateCancel.set(false); duplicateScanning = true; duplicatePairs = emptyList(); duplicateAt = 0; busy = true
        status = "Scanning for exact copies and similar photos…"
        val token = epoch.get(); val photos = library.photos
        worker.execute {
            val fingerprints = mutableListOf<PhotoFingerprint>(); var skipped = 0
            val result = runCatching {
                for ((index,id) in photos.withIndex()) {
                    check(token == epoch.get() && !duplicateCancel.get()) { "Duplicate scan canceled." }
                    val bytes = native(5, name = id)
                    try {
                        val decoded = decodePhoto(bytes, 64)
                        if (decoded == null) { skipped++; continue }
                        try {
                            val small = Bitmap.createScaledBitmap(decoded.bitmap, 9, 8, true)
                            try {
                                val pixels = IntArray(72); small.getPixels(pixels,0,9,0,0,9,8)
                                var hash = 0L
                                fun luma(c: Int) = android.graphics.Color.red(c)*299 + android.graphics.Color.green(c)*587 + android.graphics.Color.blue(c)*114
                                for (y in 0..7) for (x in 0..7) if (luma(pixels[y*9+x]) > luma(pixels[y*9+x+1])) hash = hash or (1L shl (y*8+x))
                                val color = listOf(pixels.sumOf { android.graphics.Color.red(it) }/72,pixels.sumOf { android.graphics.Color.green(it) }/72,pixels.sumOf { android.graphics.Color.blue(it) }/72)
                                val exact = java.security.MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
                                fingerprints.add(PhotoFingerprint(id,exact,hash,decoded.width,decoded.height,color))
                                pixels.fill(0)
                            } finally { if (small !== decoded.bitmap) { small.eraseColor(0); small.recycle() } }
                        } finally { decoded.wipe() }
                    } finally { bytes.fill(0) }
                    native(68)
                    runOnUiThread { if (token == epoch.get()) { lastTouch = SystemClock.elapsedRealtime(); status = "Scanning photo ${index+1} of ${photos.size}…" } }
                }
                val ignored = native(76).toString(Charsets.UTF_8).lines().toSet()
                val pairs = mutableListOf<DuplicateCandidate>()
                pairs@ for ((row,a) in fingerprints.withIndex()) for (column in row+1 until fingerprints.size) {
                    val b = fingerprints[column]
                    check(token == epoch.get() && !duplicateCancel.get()) { "Duplicate scan canceled." }
                    val exact = a.exact == b.exact
                    val x = a.width.toLong()*b.height; val y = b.width.toLong()*a.height
                    val similar = x > 0 && y > 0 && kotlin.math.abs(x-y) <= maxOf(x,y)/20 && java.lang.Long.bitCount(a.hash xor b.hash) <= 5 && a.color.zip(b.color).all { (a,b) -> kotlin.math.abs(a-b) <= 24 }
                    if ((exact || similar) && "${minOf(a.id,b.id)}:${maxOf(a.id,b.id)}" !in ignored) pairs.add(DuplicateCandidate(a.id,b.id,exact))
                    if (pairs.size >= 10000) break@pairs
                }
                pairs.sortedBy { !it.exact }
            }
            fingerprints.clear()
            runOnUiThread {
                if (token != epoch.get()) return@runOnUiThread
                busy = false; duplicateScanning = false
                result.onSuccess { duplicatePairs = it; status = "${it.size} candidate pairs · $skipped unreadable photos skipped. Nothing is deleted automatically." }
                    .onFailure { duplicatePairs = null; status = it.message ?: "Couldn’t finish duplicate scan." }
            }
        }
    }
    private fun duplicateAction(ignore: Boolean, remove: String? = null) {
        val pair = duplicatePairs?.getOrNull(duplicateAt) ?: return
        libraryOperation(if (ignore) "Marked as not duplicates. Upload local changes to share this decision." else "Moved to Trash.", after = {
            duplicatePairs = duplicatePairs?.filter { candidate -> if (ignore) candidate != pair else candidate.first != remove && candidate.second != remove }
            duplicateAt = duplicateAt.coerceAtMost((duplicatePairs?.size ?: 1)-1).coerceAtLeast(0)
            if (!ignore) { duplicateCleanupShortcut=true; status="Duplicates moved to Trash. Review their cloud backups to remove retained cloud copies." }
        }) {
            if (ignore) native(73,name=pair.first,data=pair.second.toByteArray()) else if (remove != null) native(17,name=remove)
        }
    }
    @Composable
    private fun ColumnScope.DuplicateReview() {
        BackHandler { if (duplicateScanning) duplicateCancel.set(true) else if (!busy) duplicatePairs = null }
        Text("Duplicate review",style=MaterialTheme.typography.headlineMedium)
        Text(status)
        if (duplicateCleanupShortcut) OutlinedButton(onClick=::openBackupCleanup,enabled=!busy) { Text("Review cloud backups") }
        OutlinedButton(onClick={ if (duplicateScanning) { duplicateCancel.set(true); status="Canceling scan…" } else duplicatePairs=null }, enabled=duplicateScanning || !busy) { Text(if (duplicateScanning) "Cancel scan" else "Back to photos") }
        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        val pairs = duplicatePairs.orEmpty(); val pair = pairs.getOrNull(duplicateAt)
        if (pair == null && !busy) Text("No more candidates. Photos in Trash can be restored.")
        if (pair != null) {
            Text("${if (pair.exact) "Exact file copies" else "Similar photos — review carefully"} · ${duplicateAt+1} of ${pairs.size}",style=MaterialTheme.typography.titleMedium)
            Row(Modifier.weight(1f).fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(12.dp)) {
                DuplicateImage(pair.first,Modifier.weight(1f).fillMaxHeight())
                DuplicateImage(pair.second,Modifier.weight(1f).fillMaxHeight())
            }
            Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick={ duplicateAction(true) },enabled=!busy) { Text("Not duplicates") }
                OutlinedButton(onClick={ duplicateDelete=pair.first },enabled=!busy) { Text("Trash left") }
                OutlinedButton(onClick={ duplicateDelete=pair.second },enabled=!busy) { Text("Trash right") }
                OutlinedButton(onClick={ duplicateAt=(duplicateAt+1)%pairs.size },enabled=!busy) { Text("Next pair") }
            }
            Text("Compare before deleting. Not duplicates is remembered and included in manual transfers.")
        }
        duplicateDelete?.let { id -> AlertDialog(onDismissRequest={duplicateDelete=null},title={Text("Move this photo to Trash?")},text={Text("The other photo stays in the vault. You can restore the removed photo from Trash.")},confirmButton={TextButton(onClick={duplicateDelete=null;duplicateAction(false,id)}){Text("Move to Trash")}},dismissButton={TextButton(onClick={duplicateDelete=null}){Text("Cancel")}}) }
    }
    @Composable
    private fun DuplicateImage(id: String, modifier: Modifier) {
        var photo by remember(id) { mutableStateOf<DecodedPhoto?>(null) }
        DisposableEffect(id) {
            val disposed=AtomicBoolean(false)
            loadPhoto(id,1280,disposed) { photo=it }
            onDispose { disposed.set(true); photo?.let(::retirePhoto) }
        }
        Box(modifier,contentAlignment=Alignment.Center) {
            photo?.let { Image(it.bitmap.asImageBitmap(),"Duplicate candidate",Modifier.fillMaxSize(),contentScale=ContentScale.Fit) } ?: Text("Loading preview…")
        }
    }

    private fun readCleanupStates(token: Long): Map<String,String> = driveVaultCall(token) {
        native(77).toString(Charsets.UTF_8).lineSequence().filter(String::isNotEmpty).associate { line ->
            val fields=line.split('\t'); fields[0] to fields[1]
        }
    }
    private fun checkCleanupCloudCurrent(client: SlateDrive, token: Long, folder: DriveFolder) {
        val vault=driveVaultCall(token) { native(33).toString(Charsets.UTF_8) }
        val known=driveVaultCall(token) { native(34).toString(Charsets.UTF_8).lines().filter(String::isNotEmpty).toSet() }
        val prefix="slate-sync-$vault-change-"
        check(client.records(prefix,folder).none { it.name.removePrefix(prefix) !in known }) {
            "Use Sync now first; another device has library changes this device has not received."
        }
    }
    private fun loadCleanupCandidates() {
        val folder=driveVaultFolder
        cleanupReady=false; selectedBackups=emptySet(); cleanupStates=emptyMap()
        if (folder == null) { status="Connect Google Drive and refresh this vault’s backups first."; return }
        status="Checking recorded deletions against this vault’s backups…"
        driveOperation({client,token ->
            val states=readCleanupStates(token)
            checkCleanupCloudCurrent(client,token,folder)
            states
        },failed={cleanupReady=false}) { states ->
            cleanupStates=states; cleanupReady=true
            status="Review backups of recorded deletions. Photos missing only because they weren’t downloaded are excluded."
        }
    }
    private fun openCloudBrowser() {
        managingBackups=true;cleanupOnly=false;backupMissingOnly=false;selectedBackups=emptySet();backupViewOptions=false
        backupPreviewEpoch.incrementAndGet();backupPreviewVersion++
        driveOperation({_,token->readCleanupStates(token)}) {cleanupStates=it;cleanupReady=true}
    }
    private fun openBackupCleanup() {
        if (busy) return
        duplicatePairs=null
        if (driveClient == null || driveVaultFolder == null || !driveReady) {
            navigate(LibraryPage.Drive)
            status="Connect Google Drive, then choose Manage backups → Clean up backups."
            return
        }
        page=LibraryPage.Drive; managingBackups=true; cleanupOnly=true;backupMissingOnly=false
        backupPreviewEpoch.incrementAndGet(); backupPreviewVersion++
        loadCleanupCandidates()
    }

    @Composable
    private fun ColumnScope.ManageBackups() {
        BackHandler { if (!busy) leaveBackupManager() }
        val local=(library.photos+library.trash).toSet()
        val visibleBackups=driveBackups.filter { if(cleanupOnly) cleanupReady && it.photoId in cleanupStates else !backupMissingOnly || (it.photoId !in local && it.photoId !in restoredSourceIds) }
        Text("Browse cloud backups",style=MaterialTheme.typography.titleLarge)
        driveRestoreStatus?.let {Text(it)}
        Text("Cloud copies are separate from device photos. Select previews, then restore missing photos or remove cloud copies.")
        Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            listOf("All backups","Not on this device","Deleted in Slate").forEachIndexed { filter,label ->
                val active=if(cleanupOnly) filter==2 else if(backupMissingOnly) filter==1 else filter==0
                OutlinedButton(onClick={cleanupOnly=filter==2;backupMissingOnly=filter==1;selectedBackups=emptySet();backupPreviewEpoch.incrementAndGet();backupPreviewVersion++;if(cleanupOnly) loadCleanupCandidates()},enabled=!busy && !active){Text(label)}
            }
        }
        Text("${visibleBackups.size} shown · ${selectedBackups.size} selected" + if(cleanupOnly && !cleanupReady) " · Checking recorded deletions…" else "")
        Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick=::leaveBackupManager,enabled=!busy){Text("Back to Cloud & Vaults")}
            OutlinedButton(onClick={backupPreviewEpoch.incrementAndGet();selectedBackups=emptySet();if(cleanupOnly){cleanupReady=false;cleanupStates=emptyMap()};refreshDrive()},enabled=!busy){Text("Refresh")}
            OutlinedButton(onClick={backupViewOptions=!backupViewOptions},enabled=!busy){Text("View options")}
            OutlinedButton(onClick={val visible=visibleBackups.map{it.fileId}.toSet();selectedBackups=if(selectedBackups==visible) emptySet() else visible},enabled=!busy && visibleBackups.isNotEmpty()){Text(if(selectedBackups.size==visibleBackups.size && visibleBackups.isNotEmpty()) "Clear selection" else "Select all shown")}
        }
        Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick={confirmBackupRestore=true},enabled=!busy && driveBackups.any{it.fileId in selectedBackups && it.photoId !in local && it.photoId !in restoredSourceIds}){Text("Restore selected")}
            OutlinedButton(onClick={confirmBackupDelete=true},enabled=!busy && selectedBackups.isNotEmpty()){Text("Remove selected from cloud")}
            OutlinedButton(onClick={selectedBackups=visibleBackups.map{it.fileId}.toSet();confirmBackupDelete=true},enabled=!busy && visibleBackups.isNotEmpty()){Text("Remove all shown (${visibleBackups.size})")}
        }
        if(backupViewOptions) Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick={backupListView=!backupListView;saveBackupView()},enabled=!busy){Text(if(backupListView) "Grid view" else "List view")}
            OutlinedButton(onClick={backupHidden=!backupHidden;backupPreviewEpoch.incrementAndGet();backupPreviewVersion++;saveBackupView()},enabled=!busy){Text(if(backupHidden) "Show thumbnails" else "Hide thumbnails")}
        }
        if(confirmBackupRestore) {
            val copies=driveBackups.filter{it.fileId in selectedBackups && it.photoId !in local && it.photoId !in restoredSourceIds}
            AlertDialog(onDismissRequest={confirmBackupRestore=false},title={Text("Restore ${copies.size} photos?")},text={Text("Missing photos return to this vault. Permanently deleted photos are recovered as new copies. Existing device photos are kept.")},confirmButton={TextButton(onClick={confirmBackupRestore=false;requestRestore(copies)}){Text("Restore")}},dismissButton={TextButton(onClick={confirmBackupRestore=false}){Text("Cancel")}})
        }
        if (backupViewOptions && !backupListView) {
            Text("Thumbnail size")
            Slider(value = backupTileSize, onValueChange = { backupTileSize = it }, valueRange = 112f..280f, onValueChangeFinished = ::saveBackupView)
        }
        if (visibleBackups.isEmpty() && (!cleanupOnly || cleanupReady)) Text(if (cleanupOnly) "No cloud backups match recorded deletions in this vault." else "This folder has no photo backups.")
        LazyVerticalGrid(columns = if (backupListView) GridCells.Fixed(1) else GridCells.Adaptive(backupTileSize.dp), modifier = Modifier.weight(1f),
            horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            itemsIndexed(visibleBackups, key = { _, backup -> backup.fileId }) { index, backup ->
                key(backupPreviewVersion) { BackupPreview(backup, index + 1) }
            }
        }
        if (confirmBackupDelete) {
            AlertDialog(onDismissRequest = { confirmBackupDelete = false }, title = { Text("${if (cleanupOnly) "Remove" else "Delete"} ${selectedBackups.size} backups from Drive?") },
                text = { Text(if (cleanupOnly) "Move these cloud copies to Google Drive Trash? Slate photos stay in Trash. Restoring a photo makes it eligible for backup again." else "Move these cloud copies to Google Drive Trash? Your device photos stay in Slate. Active photos may be backed up again.") },
                confirmButton = { TextButton(onClick = { confirmBackupDelete = false; deleteSelectedBackups() }) { Text("Delete from Drive") } },
                dismissButton = { TextButton(onClick = { confirmBackupDelete = false }) { Text("Cancel") } })
        }
    }

    private fun leaveBackupManager() {
        managingBackups = false
        cleanupOnly=false; backupMissingOnly=false; cleanupReady=false; cleanupStates=emptyMap()
        selectedBackups = emptySet()
        backupPreviewEpoch.incrementAndGet()
    }

    @Composable
    private fun BackupPreview(backup: DriveBackup, number: Int) {
        var preview by remember(backup) { mutableStateOf<DecodedPhoto?>(null) }
        var loaded by remember(backup) { mutableStateOf(false) }
        DisposableEffect(backup, backupHidden) {
            val disposed = AtomicBoolean(false)
            val token = epoch.get()
            val generation = backupPreviewEpoch.get()
            val client = driveClient
            if (!backupHidden) driveWorker.execute {
                if (client == null || disposed.get() || token != epoch.get() || generation != backupPreviewEpoch.get()) return@execute
                val image = runCatching {
                    val cipher = client.download(backup)
                    if (disposed.get() || token != epoch.get() || generation != backupPreviewEpoch.get()) return@runCatching null
                    val bytes = driveVaultCall(token) { native(46, name = backup.photoId, data = cipher) }
                    try { decodePhoto(bytes, 320) } finally { bytes.fill(0) }
                }.getOrNull()
                runOnUiThread {
                    if (!disposed.get() && token == epoch.get() && generation == backupPreviewEpoch.get()) {
                        preview = image
                        loaded = true
                    } else image?.wipe()
                }
            }
            onDispose { disposed.set(true); preview?.let(::retirePhoto) }
        }
        val selectable = !busy
        val state=when(backup.photoId){in library.photos->"On this device";in library.trash->"In Slate Trash";in restoredSourceIds->"Recovered";else->if(backup.photoId in cleanupStates) "Deleted in Slate" else "Not on this device"}
        Column {
        OutlinedCard(onClick = {
            selectedBackups = if (backup.fileId in selectedBackups) selectedBackups - backup.fileId else selectedBackups + backup.fileId
        }, enabled = selectable, modifier = Modifier.fillMaxWidth()) {
            if (backupListView) {
                Row(Modifier.padding(8.dp), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                        if (backupHidden) Text("◇") else preview?.let { Image(it.bitmap.asImageBitmap(), "Backup $number", Modifier.fillMaxSize(), contentScale = ContentScale.Crop) } ?: Text("…")
                    }
                    Text("${if (backup.fileId in selectedBackups) "✓ " else ""}Backup $number · $state")
                }
            } else {
                Box(Modifier.fillMaxWidth().aspectRatio(1f), contentAlignment = Alignment.Center) {
                    if (backupHidden) Text("◇", style = MaterialTheme.typography.headlineLarge)
                    else preview?.let { Image(it.bitmap.asImageBitmap(), "Backup $number", Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
                        ?: Text(if (loaded) "Preview unavailable for this vault" else "Loading preview…", Modifier.padding(10.dp))
                    if (backup.fileId in selectedBackups) Surface(Modifier.align(Alignment.TopEnd).padding(8.dp), color = MaterialTheme.colorScheme.primaryContainer) { Text("✓", Modifier.padding(6.dp)) }
                }
                Text("Backup $number · $state", Modifier.padding(8.dp), style = MaterialTheme.typography.bodySmall)
            }
        }
        Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            if(backup.photoId !in library.photos && backup.photoId !in library.trash && backup.photoId !in restoredSourceIds) TextButton(onClick={selectedBackups=setOf(backup.fileId);confirmBackupRestore=true},enabled=!busy){Text("Restore")}
            TextButton(onClick={selectedBackups=setOf(backup.fileId);confirmBackupDelete=true},enabled=!busy){Text("Remove from cloud")}
        }
        }
    }

    private fun saveBackupView() {
        getPreferences(MODE_PRIVATE).edit().putBoolean("backupList", backupListView).putBoolean("backupHidden", backupHidden).putFloat("backupTileSize", backupTileSize).apply()
    }

    private fun deleteSelectedBackups() {
        val folder = driveVaultFolder ?: return
        val cleaning=cleanupOnly
        val selected = driveBackups.filter { it.fileId in selectedBackups }
        backupPreviewEpoch.incrementAndGet()
        driveOperation({ client, token ->
            if (cleaning) {
                val eligible=readCleanupStates(token)
                check(selected.all { it.photoId in eligible }) { "The deletion state changed. Refresh cleanup and review the list again." }
                checkCleanupCloudCurrent(client,token,folder)
            }
            val removed = mutableSetOf<String>()
            var failed = 0
            var error: String? = null
            for ((index,backup) in selected.withIndex()) {
                check(token == epoch.get()) { "Slate locked during backup deletion." }
                driveVaultCall(token) { check(native(68).firstOrNull() == 1.toByte()) { "Unlock Slate to continue backup cleanup." } }
                runOnUiThread { if (token == epoch.get()) { lastTouch=SystemClock.elapsedRealtime(); status="Removing backup ${index+1} of ${selected.size}…" } }
                runCatching { client.trashBackup(folder, backup) }.onSuccess { removed.add(backup.fileId) }
                    .onFailure { failed++; error = it.message }
            }
            Triple(removed, failed, error)
        }, failed={ if (cleaning) { cleanupReady=false; selectedBackups=emptySet() } }) { (removed, failed, error) ->
            driveBackups = driveBackups.filter { it.fileId !in removed }
            selectedBackups = selectedBackups - removed
            backupPreviewVersion++
            status = "${removed.size} backups moved to Drive Trash · $failed failed" + (error?.let { ". $it" } ?: ".")
        }
    }

    private fun requestRestore(backups: List<DriveBackup>) {
        if (restoreSource == null) restoreDriveBackups(backups) else restoreRequest = backups
    }

    private fun prefetchNeighbors(ids: List<String>) {
        (neighborRequests.keys - ids.toSet()).forEach { neighborRequests.remove(it)?.set(true) }
        (neighborPreviews.keys - ids.toSet()).forEach { neighborPreviews.remove(it)?.let(::retirePhoto) }
        for (id in ids) {
            if (id in unreadablePhotos || id in neighborRequests || id in neighborPreviews) continue
            val request = AtomicBoolean(false)
            neighborRequests[id] = request
            loadPhoto(id, 1280, request, priority = 1) { preview ->
                neighborRequests.remove(id)
                if (preview != null) neighborPreviews[id] = preview
            }
        }
    }

    private fun openAlbum(index: Int) {
        if (busy) return
        albumIndex = index
        applyLibrary(library)
    }

    private fun openAction(next: LibraryAction, photos: List<String> = emptyList()) {
        actionIds = photos
        action = next
    }

    @Composable
    private fun LibraryDialog(current: LibraryAction, inTrash: Boolean) {
        val photos = actionIds
        var name by remember(current) { mutableStateOf("") }
        var removeDriveBackup by remember(current) { mutableStateOf(false) }
        val title = when (current) {
            LibraryAction.NewAlbum -> "New album"
            LibraryAction.DeleteAlbum -> "Delete empty album?"
            LibraryAction.RemoveMainAlbum -> "Replace Main Album"
            LibraryAction.Move -> "Move to album"
            LibraryAction.Delete -> "Delete ${if (photos.size == 1) "photo" else "photos"}?"
            LibraryAction.Restore -> "Restore ${if (photos.size == 1) "photo" else "photos"}?"
            LibraryAction.DeleteForever -> "Delete forever?"
            LibraryAction.Export -> "Export original?"
            LibraryAction.PhotoMenu -> "Photo actions"
        }
        fun move(destination: String) {
            action = null
            libraryOperation("Photos moved.") { native(14, name = destination, data = photos.joinToString("\n").toByteArray()) }
        }
        AlertDialog(onDismissRequest = { action = null }, title = { Text(title) }, text = {
            when (current) {
                LibraryAction.NewAlbum -> OutlinedTextField(name, { name = it }, label = { Text("Album name") }, singleLine = true)
                LibraryAction.RemoveMainAlbum -> Column(Modifier.heightIn(max=300.dp).verticalScroll(rememberScrollState())) {
                    Text("Choose a replacement. Main Album photos move there, and new imports use it. No photos are deleted.")
                    library.albums.forEach { destination -> OutlinedButton(onClick={name=destination}) {Text(if(name==destination) "✓ $destination" else destination)} }
                }
                LibraryAction.Move -> Column(Modifier.heightIn(max = 240.dp).verticalScroll(rememberScrollState())) {
                    if(library.defaultAlbum==null) TextButton(onClick = { move("") }) { Text("Main Album") }
                    library.albums.forEach { destination -> TextButton(onClick = { move(destination) }) { Text(destination) } }
                }
                LibraryAction.PhotoMenu -> Column {
                    if (!inTrash) {
                        TextButton(onClick = { action = LibraryAction.Export }) { Text("Export original…") }
                        if (driveReady) TextButton(onClick = { action = null; backupPhotos(photos) }) { Text("Back up to Google Drive") }
                        TextButton(onClick = { action = LibraryAction.Move }) { Text("Move to album") }
                    } else TextButton(onClick = { action = LibraryAction.Restore }) { Text("Restore") }
                    TextButton(onClick = { action = if (inTrash) LibraryAction.DeleteForever else LibraryAction.Delete }) {
                        Text(if (inTrash) "Delete forever" else "Delete")
                    }
                }
                LibraryAction.DeleteAlbum -> Text("Remove this empty album from Slate.")
                LibraryAction.Delete -> Text("The selected photos will move to Trash for up to 30 days.")
                LibraryAction.Restore -> Text("Return the selected photos to the library.")
                LibraryAction.DeleteForever -> Column {
                    Text("Permanently remove these selected photos from this device.")
                    Row(verticalAlignment=Alignment.CenterVertically) {Checkbox(checked=removeDriveBackup,onCheckedChange={removeDriveBackup=it});Text("Also remove the Google Drive backup")}
                    if(removeDriveBackup) Text("Only these photos’ cloud copies go to Drive Trash. Offline or failed removals are saved for retry.")
                }
                LibraryAction.Export -> Text("The exported copy will be outside Slate and unencrypted.")
            }
        }, confirmButton = {
            if (current != LibraryAction.PhotoMenu && current != LibraryAction.Move) {
                TextButton(enabled = current !in listOf(LibraryAction.NewAlbum,LibraryAction.RemoveMainAlbum) || name.isNotBlank(), onClick = {
                    action = null
                    when (current) {
                        LibraryAction.RemoveMainAlbum -> {val destination=name;albumIndex=null;libraryOperation("Main Album removed. $destination is the default album."){native(94,name=destination)}}
                        LibraryAction.NewAlbum -> { val albumName = name; libraryOperation("Album created.") { native(12, name = albumName) } }
                        LibraryAction.DeleteAlbum -> library.albums.getOrNull(albumIndex ?: -1)?.let { albumName ->
                            albumIndex = null
                            libraryOperation("Album deleted.") { native(13, name = albumName) }
                        }
                        LibraryAction.Delete -> changePhotos(photos, 17, "Moved to Trash.")
                        LibraryAction.Restore -> changePhotos(photos, 18, "Photos restored.")
                        LibraryAction.DeleteForever -> if (!removeDriveBackup) changePhotos(photos,19,"Photos permanently deleted.") else libraryOperation("Local copies deleted. Selected Drive removals are saved.",after=::removeQueuedBackups) {native(90,data=photos.joinToString("\n").toByteArray());for(id in photos) native(19,name=id)}
                        LibraryAction.Export -> photos.firstOrNull()?.let(::startExport)
                        else -> Unit
                    }
                }) { Text(when (current) {
                    LibraryAction.NewAlbum -> "Create"
                    LibraryAction.RemoveMainAlbum -> "Use this album"
                    LibraryAction.Restore -> "Restore"
                    LibraryAction.Export -> "Export"
                    else -> "Delete"
                }) }
            }
        }, dismissButton = { TextButton(onClick = { action = null }) { Text("Cancel") } })
    }

    private fun changePhotos(photos: List<String>, op: Int, message: String) {
        if (op == 19) restoredSourceIds = emptySet()
        val token = epoch.get()
        libraryOperation(message) {
            for (id in photos) {
                if (token != epoch.get()) break
                native(op, name = id)
            }
        }
    }

    private fun saveGalleryView() {
        getPreferences(MODE_PRIVATE).edit().putBoolean("galleryList", galleryListView).putBoolean("galleryHidden", galleryHidden).putFloat("galleryTileSize", galleryTileSize).apply()
    }

    @Composable
    private fun PhotoTile(id: String, label: String, onClick: () -> Unit, onLongClick: (() -> Unit)? = null) {
        var thumbnail by remember(id, galleryHidden, library.rotations[id]) { mutableStateOf<Bitmap?>(null) }
        var unavailable by remember(id, galleryHidden, library.rotations[id]) { mutableStateOf(false) }
        DisposableEffect(id, page, galleryHidden, library.rotations[id]) {
            val disposed = AtomicBoolean(false)
            if (galleryHidden) { unavailable = false } else if (id in unreadablePhotos) {
                unavailable = true
            } else {
                loadPhoto(id, 320, disposed, priority = 3) { photo ->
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
        Surface(
            (if (galleryListView) Modifier.fillMaxWidth().height(64.dp) else Modifier.aspectRatio(1f)).clip(RoundedCornerShape(12.dp))
                .then(if (draggedPhotoId == id) Modifier.border(3.dp,MaterialTheme.colorScheme.primary,RoundedCornerShape(12.dp)) else Modifier)
                .combinedClickable(enabled = !busy, onClick = onClick, onLongClick = if (manualOrder) null else onLongClick),
            color = MaterialTheme.colorScheme.surfaceContainer,
        ) {
            Box(Modifier.fillMaxSize()) {
                val photo = thumbnail
                if (galleryHidden) {
                    Text("◇", modifier = (if (galleryListView) Modifier.size(52.dp) else Modifier.fillMaxSize()).align(Alignment.CenterStart).wrapContentSize(Alignment.Center), style = MaterialTheme.typography.headlineMedium)
                } else if (photo != null) {
                    Image(photo.asImageBitmap(), label, if (galleryListView) Modifier.size(52.dp).align(Alignment.CenterStart).padding(4.dp) else Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                } else {
                    Text(if (unavailable) "Preview unavailable" else "Loading preview",
                        modifier = Modifier.align(Alignment.Center).padding(8.dp),
                        style = MaterialTheme.typography.bodySmall)
                }
                if (galleryListView) Text(label, modifier = Modifier.align(Alignment.CenterStart).padding(start = 76.dp, end = 40.dp))
                if (id in selected) {
                    Surface(Modifier.align(Alignment.TopEnd).padding(8.dp), shape = RoundedCornerShape(8.dp),
                        color = MaterialTheme.colorScheme.primaryContainer) {
                        Text("\u2713", Modifier.padding(horizontal = 8.dp, vertical = 4.dp))
                    }
                }
                if (driveReady && driveBackups.any { it.photoId == id }) {
                    Surface(Modifier.align(Alignment.BottomStart).padding(6.dp), shape = RoundedCornerShape(6.dp),
                        color = MaterialTheme.colorScheme.surfaceContainer) {
                        Text("Drive copy", Modifier.padding(horizontal = 6.dp, vertical = 3.dp), style = MaterialTheme.typography.labelSmall)
                    }
                }
            }
        }
    }

    @Composable
    private fun UnlockForm() {
        if (kind == VaultKind.Pin && !recovering && !addingVault) {
            PinPad(pass.length, !busy && retrySeconds == 0,
                if (retrySeconds > 0) "Try again in ${retrySeconds}s" else status,
                onDigit = { digit ->
                    if (!busy && retrySeconds == 0 && pass.length < 4) {
                        pass += digit
                        if (pass.length == 4) authenticate(CoreBridge.UNLOCK)
                    }
                },
                onBackspace = { pass = pass.dropLast(1) },
                onRecover = { pass = ""; recovering = true })
            return
        }
        val creating = kind == VaultKind.New || addingVault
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
                    addingVault -> CoreBridge.CREATE_ADDITIONAL_PIN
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
        if (addingVault) {
            TextButton(onClick = { pass = ""; confirmation = ""; addingVault = false; status = "Enter your PIN to unlock Slate." },
                enabled = !busy) { Text("Back to unlock") }
        } else if (!creating) {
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
        val lockMinutes = timeout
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
                native(20, name = lockMinutes.toString())
                val data = readLibrary(purgeTrash = true)
                val output = result.toString(Charsets.UTF_8)
                runOnUiThread {
                    if (token == epoch.get()) {
                        if (op != CoreBridge.UNLOCK) kind = VaultKind.Pin
                        failedPins = 0; retryAt = 0; retrySeconds = 0; recovering = false; addingVault = false
                        savePinThrottle()
                        unlocked = true; lastTouch = SystemClock.elapsedRealtime(); applyLibrary(data); recoveryOutput = output; busy = false
                        status = "Vault unlocked. Photos stay encrypted on this device."
                        finishExport()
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
                        if (pinAttempt) savePinThrottle()
                        status = e.message ?: "Vault operation failed."
                        readVaultKind(updateStatus = false)
                    }
                }
            }
            finally { password.fill(0); recovery.fill(0); key?.fill(0); result?.fill(0) }
        }
    }

    private fun savePinThrottle() {
        getPreferences(MODE_PRIVATE).edit().putInt("failedPins", failedPins).putLong("pinRetryAt", retryAt).apply()
    }
    private fun importPhoto(uri: Uri) {
        val token = epoch.get(); busy = true
        val processed = imports.imported + imports.skipped
        status = "Importing photo ${processed + 1} of ${processed + imports.pending.size}…"
        val destination = imports.album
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
                            if (token != epoch.get()) return@execute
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
                check(supportedPhotoDimensions(bounds.outWidth, bounds.outHeight)) {
                    "Photo dimensions exceed Slate’s limit of 50 megapixels or 16,384 pixels per side."
                }
                if (token != epoch.get()) return@execute
                vaultOperation = true
                val importedId = native(3, data = bytes, name = "Photo").toString(Charsets.UTF_8)
                id = importedId
                if (destination != null && token == epoch.get()) native(14, name = destination, data = importedId.toByteArray())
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
        if (imports.pending.isNotEmpty()) {
            importPendingPhoto()
        } else {
            val message = "${imports.imported} imported · ${imports.skipped} skipped" +
                (imports.lastError?.let { ". $it" } ?: ".")
            if (imports.imported > 0) clearPhoto()
            libraryOperation(message) { }
        }
    }

    private fun view(id: String): Boolean {
        if (busy) return false
        if (id in unreadablePhotos) { status = "Slate couldn’t display this photo."; return false }
        detailRequest?.set(true)
        detailRequest = null
        val preview = neighborPreviews.remove(id)
        if (preview != null) {
            showPhoto(id, preview)
            val request = AtomicBoolean(false)
            detailRequest = request
            loadPhoto(id, 2560, request, priority = 2) { detail ->
                if (detail != null) showPhoto(id, detail)
            }
            return true
        }
        busy = true
        loadPhoto(id, 2560) { photo ->
            busy = false
            if (photo == null) {
                status = "Slate couldn’t display this photo. You can still open other photos."
            } else {
                showPhoto(id, photo)
            }
        }
        return true
    }

    private fun showPhoto(id: String, photo: DecodedPhoto) {
        val old = openedPhoto
        openedPhoto = photo
        openedId = id
        if (old != null) retirePhoto(old)
        status = "Vault unlocked. Photos stay encrypted on this device."
    }

    private fun retirePhoto(photo: DecodedPhoto) {
        retiredPhotos.add(photo)
        val frames = Choreographer.getInstance()
        // The canvas can still have a draw scheduled for the previous bitmap.
        frames.postFrameCallback {
            frames.postFrameCallback { if (retiredPhotos.remove(photo)) photo.wipe() }
        }
    }

    private fun loadPhoto(id: String, maxSide: Int, disposed: AtomicBoolean? = null, priority: Int = 0, loaded: (DecodedPhoto?) -> Unit) {
        val token = epoch.get()
        val readOp = if (page == LibraryPage.Trash) 16 else 5
        worker.execute(priority) {
            if (token != epoch.get() || token == failedReadEpoch || disposed?.get() == true) return@execute
            val bytes = try {
                native(readOp, name = id)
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
                decodePhoto(bytes, maxSide, library.rotations[id] ?: 0)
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
        enterFullscreen()
        importPendingPhoto()
        finishExport()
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
    private fun enterFullscreen() {
        WindowCompat.getInsetsController(window, window.decorView).apply {
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            hide(WindowInsetsCompat.Type.systemBars())
        }
    }

    private fun closeSlate() {
        if (closing) return
        closing = true
        lock()
        finishAndRemoveTask()
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (unlocked && event.actionMasked in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE)) {
            val now = SystemClock.elapsedRealtime()
            if (now - lastTouch >= 500) {
                lastTouch = now
                val token = epoch.get()
                worker.execute { if (token == epoch.get()) runCatching { native(22) } }
            }
        }
        return super.dispatchTouchEvent(event)
    }

    override fun onStop() {
        if (!closing) {
            if (externalFlow) lock() else closeSlate()
        }
        super.onStop()
    }
    override fun onDestroy() {
        unregisterReceiver(screenOff)
        handler.removeCallbacks(timer)
        if (isFinishing) imports.pending.forEach(::releasePhoto)
        worker.shutdown()
        driveWorker.shutdownNow()
        super.onDestroy()
    }
}

private class VaultWorker {
    private val sequence = AtomicLong()
    private val executor = ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS, PriorityBlockingQueue())

    fun execute(priority: Int = 0, action: () -> Unit) {
        executor.execute(VaultWork(priority, sequence.getAndIncrement(), action))
    }

    fun shutdown() = executor.shutdown()

    private class VaultWork(val priority: Int, val order: Long, val action: () -> Unit) : Runnable, Comparable<VaultWork> {
        override fun run() = action()
        override fun compareTo(other: VaultWork): Int = if (priority == other.priority) order.compareTo(other.order)
        else priority.compareTo(other.priority)
    }
}

internal class DecodedPhoto(val bitmap: Bitmap, val width: Int, val height: Int) {
    fun wipe() {
        bitmap.eraseColor(0)
        bitmap.recycle()
    }
}

// Include the common 8192 × 6144 camera resolution marketed as 50 MP.
internal fun supportedPhotoDimensions(width: Int, height: Int): Boolean =
    width in 1..16384 && height in 1..16384 && width.toLong() * height <= 50_331_648L

internal fun decodePhoto(bytes: ByteArray, maxSide: Int, turns: Int = 0): DecodedPhoto? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (!supportedPhotoDimensions(bounds.outWidth, bounds.outHeight)) return null

    val options = BitmapFactory.Options().apply {
        inMutable = true
        inSampleSize = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / inSampleSize > maxSide) inSampleSize *= 2
    }
    val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: return null
    if (turns == 0) return DecodedPhoto(bitmap, bounds.outWidth, bounds.outHeight)
    val matrix = android.graphics.Matrix().apply { postRotate(turns * 90f) }
    val rotated = Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
    if (rotated !== bitmap) { bitmap.eraseColor(0); bitmap.recycle() }
    return if (turns % 2 == 1) DecodedPhoto(rotated, bounds.outHeight, bounds.outWidth) else DecodedPhoto(rotated, bounds.outWidth, bounds.outHeight)
}

private class WipingOutput : java.io.ByteArrayOutputStream() {
    override fun close() { buf.fill(0); reset(); super.close() }
}
