package app.beam.android

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.widget.Toast

/**
 * An invisible screen that sends text to the PC's clipboard, then closes.
 *
 * Android 10+ only lets the app in front read the clipboard, so "Send clipboard"
 * (the notification button and the Quick Settings tile) opens this for a moment.
 * It also handles "Beam to PC" in the menu that appears when you select text in
 * any app (ACTION_PROCESS_TEXT), which needs no clipboard at all.
 */
class ClipActivity : Activity() {
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Beam.start(this)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || done) return
        done = true
        val selected = if (intent?.action == Intent.ACTION_PROCESS_TEXT) intent.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT)?.toString() else null
        val msg = Beam.sendClipboard(this, explicit = true, given = selected)
        if (msg != null) Toast.makeText(applicationContext, msg, Toast.LENGTH_SHORT).show()
        finish()
        overridePendingTransition(0, 0)
    }
}
