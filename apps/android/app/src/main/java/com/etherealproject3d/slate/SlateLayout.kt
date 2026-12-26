package com.etherealproject3d.slate

import android.content.res.Configuration
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

internal enum class LibraryPage(val label: String) {
    Albums("Albums"), Photos("All Photos"), Trash("Trash"), Drive("Cloud & Vaults"), Settings("Settings")
}

@Composable
internal fun PinPad(
    entered: Int, enabled: Boolean, status: String, onDigit: (String) -> Unit,
    onBackspace: () -> Unit, onRecover: () -> Unit,
) {
    val keys = listOf(listOf("1", "2", "3"), listOf("4", "5", "6"), listOf("7", "8", "9"), listOf("", "0", "⌫"))
    OutlinedCard(Modifier.widthIn(max = 400.dp).fillMaxWidth()) {
        Column(Modifier.padding(24.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            Text("Unlock Slate", style = MaterialTheme.typography.headlineMedium)
            Row(Modifier.padding(vertical = 12.dp).semantics { contentDescription = "$entered of 4 digits entered" },
                horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                repeat(4) { index ->
                    Surface(shape = CircleShape, modifier = Modifier.size(10.dp),
                        color = if (index < entered) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant) {}
                }
            }
            keys.forEach { row ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    row.forEach { key ->
                        if (key.isEmpty()) Spacer(Modifier.weight(1f))
                        else FilledTonalButton(
                            onClick = { if (key == "⌫") onBackspace() else onDigit(key) },
                            enabled = enabled,
                            modifier = Modifier.weight(1f).heightIn(min = 48.dp).then(
                                if (key == "⌫") Modifier.semantics { contentDescription = "Backspace" } else Modifier),
                        ) { Text(key, style = MaterialTheme.typography.titleLarge) }
                    }
                }
            }
            TextButton(onClick = onRecover, enabled = enabled) { Text("Forgot PIN?") }
            Text(status, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
internal fun LibraryLayout(
    page: LibraryPage, navigate: (LibraryPage) -> Unit, lock: () -> Unit, fullscreen: Boolean,
    content: @Composable ColumnScope.() -> Unit,
) {
    val landscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    val insets = Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)
    val nav: @Composable (LibraryPage) -> Unit = { item ->
        FilterChip(selected = page == item, onClick = { navigate(item) }, label = { Text(item.label) })
    }
    if (landscape) {
        Row(insets) {
            if (!fullscreen) Surface(Modifier.width(168.dp).fillMaxHeight(), color = MaterialTheme.colorScheme.surfaceContainer) {
                Column(Modifier.padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("Slate", style = MaterialTheme.typography.titleLarge)
                    SidebarItem(LibraryPage.Albums, page, navigate)
                    SidebarItem(LibraryPage.Photos, page, navigate)
                    SidebarItem(LibraryPage.Trash, page, navigate)
                    Spacer(Modifier.weight(1f))
                    SidebarItem(LibraryPage.Drive, page, navigate)
                    SidebarItem(LibraryPage.Settings, page, navigate)
                    HorizontalDivider()
                    TextButton(onClick = lock) { Text("Lock") }
                }
            }
            Column(Modifier.weight(1f).fillMaxHeight().padding(if (fullscreen) 0.dp else 16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
        }
    } else {
        Column(insets) {
            if (!fullscreen) Surface(color = MaterialTheme.colorScheme.surfaceContainer) {
                Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    LibraryPage.entries.forEach { nav(it) }
                    TextButton(onClick = lock) { Text("Lock") }
                }
            }
            Column(Modifier.weight(1f).fillMaxWidth().padding(if (fullscreen) 0.dp else 16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
        }
    }
}

@Composable
private fun SidebarItem(item: LibraryPage, page: LibraryPage, navigate: (LibraryPage) -> Unit) {
    val active = item == page
    Surface(onClick = { navigate(item) }, modifier = Modifier.fillMaxWidth(), shape = MaterialTheme.shapes.small,
        color = if (active) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer) {
        Text(item.label, Modifier.padding(horizontal = 14.dp, vertical = 12.dp), style = MaterialTheme.typography.labelLarge)
    }
}
