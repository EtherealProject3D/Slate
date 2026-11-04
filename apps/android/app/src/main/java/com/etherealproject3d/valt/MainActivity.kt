package com.etherealproject3d.valt

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    Column(modifier = Modifier.padding(24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                        Text("Valt", style = MaterialTheme.typography.headlineLarge)
                        Text("Your private space", style = MaterialTheme.typography.titleMedium)
                        Text("Vault locked. Secure import is coming soon.")
                        Button(onClick = {}, enabled = false) { Text("Import photos") }
                    }
                }
            }
        }
    }
}
