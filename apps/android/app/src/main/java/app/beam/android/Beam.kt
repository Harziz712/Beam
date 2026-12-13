package app.beam.android

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.webkit.MimeTypeMap
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

// ------------------------------------------------------------------ models

data class Device(
    val id: String,
    val short: String,
    val name: String,
    val platform: String,
    val paired: Boolean,
    val address: String?,
    val nearby: Boolean,
)

data class Received(val name: String, val path: String, val size: Long, val from: String, val at: Long)

data class BeamState(
    val me: String = "",
    val short: String = "",
    val addresses: List<String> = emptyList(),
    val listenError: String? = null,
    val pairingSecondsLeft: Int = 0,
    val paired: List<Device> = emptyList(),
    val nearby: List<Device> = emptyList(),
    val received: List<Received> = emptyList(),
)

data class OfferedFile(val name: String, val size: Long)

sealed class Question(open val id: Long, open val from: String) {
    data class Pair(override val id: Long, override val from: String, val words: List<String>, val askedByThem: Boolean) : Question(id, from)
    data class Offer(override val id: Long, override val from: String, val files: List<OfferedFile>, val total: Long) : Question(id, from)
}

data class Transfer(val direction: String, val peer: String, val file: String, val done: Long, val total: Long) {
    val percent: Int get() = if (total <= 0) 0 else ((done * 100) / total).toInt()
}

data class Finished(val ok: Boolean, val message: String)

/**
 * The app's single connection to the engine. Holds what the screens show as flows,
 * and does the Android-only jobs the engine can't: naming the phone, opening picked
 * files, and saving received files into Downloads/Beam.
 */
object Beam : BeamListener {
    val state = MutableStateFlow(BeamState())
    val questions = MutableStateFlow<List<Question>>(emptyList())
    val transfer = MutableStateFlow<Transfer?>(null)
    val messages = MutableSharedFlow<Finished>(extraBufferCapacity = 16)

    private lateinit var app: Context
    @Volatile private var started = false
    /** Set by MainActivity, so questions become notifications only when it isn't on screen. */
    @Volatile var visible = false

    /** Start the engine. Returns null, or a sentence explaining why it couldn't start. */
    @Synchronized
    fun start(context: Context): String? {
        if (started) return null
        app = context.applicationContext
        val data = File(app.filesDir, "beam").apply { mkdirs() }
        val inbox = (app.getExternalFilesDir("incoming") ?: File(app.filesDir, "incoming")).apply { mkdirs() }
        Grab.attach(app)
        val error = BeamCore.start(data.path, inbox.path, deviceName(), this, Grab.anyLinkAllowed(app))
        if (error == null) {
            started = true
            refresh()
        }
        return error
    }

    fun refresh() {
        if (started) state.value = parseState(JSONObject(BeamCore.state()))
    }

    /** "itel A70" by default, or the name the user gave the phone in Settings. */
    private fun deviceName(): String {
        val custom = runCatching { Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) }.getOrNull()
        if (!custom.isNullOrBlank()) return custom
        val maker = Build.MANUFACTURER.replaceFirstChar { it.uppercase() }
        return if (Build.MODEL.startsWith(maker, ignoreCase = true)) Build.MODEL else "$maker ${Build.MODEL}"
    }

    // ------------------------------------------------------------ commands

    fun answer(q: Question, yes: Boolean) {
        questions.update { list -> list.filterNot { it.id == q.id } }
        BeamCore.answer(q.id, yes)
    }

    /** Open the picked files and hand them to the engine. Returns an error sentence or null. */
    fun send(context: Context, deviceId: String, uris: List<Uri>): String? {
        if (uris.isEmpty()) return null
        BeamCore.sendTarget(deviceId)?.let { return it }
        val resolver = context.contentResolver
        val fds = ArrayList<Int>()
        val names = ArrayList<String>()
        for ((i, uri) in uris.withIndex()) {
            try {
                val pfd = resolver.openFileDescriptor(uri, "r") ?: continue
                names += displayName(context, uri) ?: "file-${i + 1}"
                fds += pfd.detachFd()
            } catch (e: Exception) {
                // Close the ones opened so far; nothing has been handed to the engine yet.
                fds.forEach { runCatching { android.os.ParcelFileDescriptor.adoptFd(it).close() } }
                return "Couldn't open a file: ${e.message}"
            }
        }
        if (fds.isEmpty()) return "Couldn't open those files."
        return BeamCore.send(deviceId, fds.toIntArray(), names.toTypedArray())
    }

    private fun displayName(context: Context, uri: Uri): String? =
        runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull() ?: uri.lastPathSegment?.substringAfterLast('/')

    // ------------------------------------------------------- engine callbacks

    override fun onEvent(name: String, json: String) {
        try {
            when (name) {
                "state" -> state.value = parseState(JSONObject(json))
                "ask" -> {
                    val q = parseQuestion(JSONObject(json))
                    questions.update { it + q }
                }
                "ask-closed" -> {
                    val id = json.trim().toLongOrNull()
                    questions.update { list -> list.filterNot { it.id == id } }
                    Notifications.clearQuestion(app)
                }
                "progress" -> {
                    val o = JSONObject(json)
                    val t = Transfer(o.getString("direction"), o.getString("peer"), o.getString("file"), o.getLong("done"), o.getLong("total"))
                    transfer.value = t
                    Notifications.progress(app, t)
                }
                "grab" -> Grab.onEngineEvent(JSONObject(json))
                "finished" -> {
                    val o = JSONObject(json)
                    val f = Finished(o.getBoolean("ok"), o.getString("message"))
                    transfer.value = null
                    messages.tryEmit(f)
                    Notifications.finished(app, f, visible)
                    refresh()
                }
            }
        } catch (_: Exception) {
            // A malformed event must never take the app down.
        }
    }

    override fun onAttention() {
        if (!visible) {
            // The question itself arrives in the next event; give the notification a moment's head start.
            Notifications.question(app)
        }
    }

    /**
     * Move a received file into Downloads/Beam so the user finds it in Files, or a
     * grabbed video into the Gallery (Movies/Beam).
     */
    override fun onFileReceived(path: String, grabbed: Boolean): String {
        val src = File(path)
        if (grabbed) return try { Grab.saveToGallery(app, src) } catch (_: Exception) { path }
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = ContentValues().apply {
                    put(MediaStore.Downloads.DISPLAY_NAME, src.name)
                    put(MediaStore.Downloads.MIME_TYPE, mimeOf(src.name))
                    put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/Beam")
                    put(MediaStore.Downloads.IS_PENDING, 1)
                }
                val resolver = app.contentResolver
                val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return path
                resolver.openOutputStream(uri)?.use { out -> src.inputStream().use { it.copyTo(out, 256 * 1024) } }
                values.clear()
                values.put(MediaStore.Downloads.IS_PENDING, 0)
                resolver.update(uri, values, null, null)
                src.delete()
                uri.toString()
            } else {
                @Suppress("DEPRECATION")
                val dir = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "Beam")
                if (!dir.mkdirs() && !dir.isDirectory) return path
                var dest = File(dir, src.name)
                var n = 1
                while (dest.exists()) dest = File(dir, "${src.nameWithoutExtension} (${n++})${if (src.extension.isEmpty()) "" else "." + src.extension}")
                if (!src.renameTo(dest)) {
                    src.copyTo(dest)
                    src.delete()
                }
                android.media.MediaScannerConnection.scanFile(app, arrayOf(dest.path), null, null)
                dest.path
            }
        } catch (_: Exception) {
            path // Leave it in the app's own folder rather than lose it.
        }
    }

    fun mimeOf(name: String): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"

    // ------------------------------------------------------------- parsing

    private fun parseState(o: JSONObject): BeamState {
        if (!o.has("me")) return BeamState()
        return BeamState(
            me = o.getString("me"),
            short = o.optString("short"),
            addresses = o.optJSONArray("addresses").strings(),
            listenError = if (o.isNull("listen_error")) null else o.optString("listen_error"),
            pairingSecondsLeft = o.optInt("pairing_seconds_left"),
            paired = o.optJSONArray("paired").objects().map(::parseDevice),
            nearby = o.optJSONArray("nearby").objects().map(::parseDevice),
            received = o.optJSONArray("received").objects().map {
                Received(it.getString("name"), it.getString("path"), it.optLong("size"), it.optString("from"), it.optLong("at"))
            },
        )
    }

    private fun parseDevice(o: JSONObject) = Device(
        id = o.getString("id"),
        short = o.optString("short"),
        name = o.getString("name"),
        platform = o.optString("platform"),
        paired = o.optBoolean("paired"),
        address = if (o.isNull("address")) null else o.optString("address"),
        nearby = o.optBoolean("nearby"),
    )

    private fun parseQuestion(o: JSONObject): Question = when (o.getString("kind")) {
        "pair" -> Question.Pair(o.getLong("id"), o.getString("from"), o.getJSONArray("words").strings(), o.optBoolean("asked_by_them"))
        else -> Question.Offer(
            o.getLong("id"),
            o.getString("from"),
            o.getJSONArray("files").objects().map { OfferedFile(it.getString("name"), it.getLong("size")) },
            o.optLong("total"),
        )
    }

    private fun JSONArray?.objects(): List<JSONObject> = if (this == null) emptyList() else (0 until length()).map { getJSONObject(it) }
    private fun JSONArray?.strings(): List<String> = if (this == null) emptyList() else (0 until length()).map { getString(it) }
}

fun humanSize(b: Long): String = when {
    b >= 1_000_000_000 -> String.format(java.util.Locale.US, "%.2f GB", b / 1e9)
    b >= 1_000_000 -> String.format(java.util.Locale.US, "%.1f MB", b / 1e6)
    b >= 1_000 -> "${b / 1000} KB"
    else -> "$b B"
}
