package app.beam.android

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.mutableStateOf
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat

class MainActivity : ComponentActivity() {
    /** Files shared into Beam from another app, waiting for the user to pick a device. */
    val sharedUris = mutableStateOf<List<Uri>>(emptyList())
    /** A video link shared into Beam (Instagram → Share → Beam): opens Grab. */
    val sharedLink = mutableStateOf<String?>(null)

    private val askPermissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        // Beam works without them; notifications and (on Android 8–9) saving to Downloads just stay off.
        BeamService.start(this)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        Notifications.createChannels(this)
        startWithPermissions()
        takeShare(intent)
        setContent { BeamApp(activity = this) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        takeShare(intent)
    }

    override fun onStart() {
        super.onStart()
        Beam.visible = true
        Beam.refresh()
        Notifications.clearQuestion(this)
    }

    override fun onStop() {
        Beam.visible = false
        super.onStop()
    }

    private fun startWithPermissions() {
        val wanted = buildList {
            if (Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
            if (Build.VERSION.SDK_INT <= 28) add(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        }.filter { ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED }
        if (wanted.isEmpty()) BeamService.start(this) else askPermissions.launch(wanted.toTypedArray())
        // Start the engine right away too, so the screen has something to show while the dialog is up.
        Beam.start(this)
    }

    private fun takeShare(intent: Intent?) {
        intent ?: return
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)
        if (intent.action == Intent.ACTION_SEND && text != null && !intent.hasExtra(Intent.EXTRA_STREAM)) {
            sharedLink.value = text
            return
        }
        val uris: List<Uri> = when (intent.action) {
            Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE -> IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> emptyList()
        }
        if (uris.isNotEmpty()) sharedUris.value = uris
    }
}
