package app.beam.android

import android.content.ContentValues
import android.content.Context
import android.graphics.BitmapFactory
import android.media.MediaScannerConnection
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.yausername.youtubedl_android.YoutubeDL
import com.yausername.youtubedl_android.YoutubeDLRequest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

enum class GStage { Idle, Reading, Scanning, Preview, Downloading, Stashing, Done, Error }

data class GrabbedItem(val name: String, val uri: String, val size: Long, val site: String, val at: Long, val via: String?)

/** Everything the Grab screen draws. One grab at a time. */
data class GrabUi(
    val stage: GStage = GStage.Idle,
    val link: String = "",
    val site: String? = null,
    val title: String = "",
    val uploader: String? = null,
    val duration: Double? = null,
    val thumb: ImageBitmap? = null,
    val sizes: Map<String, Long> = emptyMap(),
    val quality: String = "hd",
    /** "phone": this phone downloads. "laptop": the paired PC downloads and Beams it here. */
    val where: String = "phone",
    /** Bytes so far, total (0 = unknown), bytes per second. */
    val done: Long = 0,
    val total: Long = 0,
    val speed: Long = 0,
    /** 0..1 while downloading. */
    val fraction: Float = 0f,
    /** "download" or "transfer" (coming over from the laptop). */
    val phase: String = "download",
    val savedUri: String? = null,
    val savedName: String? = null,
    val savedSize: Long = 0,
    val message: String? = null,
    /** A line under the title: setup, or why the preview is thin. */
    val note: String? = null,
    val ready: Boolean = false,
)

/**
 * Grab on the phone: yt-dlp embedded by youtubedl-android, plus the "Download on:
 * Laptop" route through the Rust engine (BeamCore.grabOn). Saved videos go to
 * Movies/Beam (they show in the Gallery) and audio to Music/Beam.
 */
object Grab {
    val ui = MutableStateFlow(GrabUi())
    val recent = MutableStateFlow<List<GrabbedItem>>(emptyList())

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val initLock = Mutex()
    private lateinit var app: Context
    @Volatile private var initialized = false
    private var processId: String? = null
    private var counter = 0

    val SITE_NAMES = mapOf("instagram" to "Instagram", "tiktok" to "TikTok", "x" to "X", "threads" to "Threads", "facebook" to "Facebook")

    fun attach(context: Context) {
        if (::app.isInitialized) return
        app = context.applicationContext
        recent.value = loadRecent()
        scope.launch { ensureReady() }
    }

    /**
     * Test switch for CI: a debug build where a file named `grab-any-link` exists in the
     * app's files folder also grabs from other links (the emulator's test server).
     */
    fun anyLinkAllowed(context: Context): Boolean =
        BuildConfig.DEBUG && File(context.filesDir, "grab-any-link").exists()

    /** Unpack yt-dlp (first time only), and let it update itself weekly. */
    private suspend fun ensureReady(): Boolean = initLock.withLock {
        if (initialized) return true
        try {
            ui.update { it.copy(note = if (it.stage == GStage.Idle) "Setting up Grab (first time only)…" else it.note) }
            YoutubeDL.getInstance().init(app)
            initialized = true
            ui.update { it.copy(ready = true, note = if (it.note?.startsWith("Setting up") == true) null else it.note) }
            maybeUpdate()
            true
        } catch (e: Throwable) {
            ui.update { it.copy(note = "Grab couldn't start on this phone: ${e.message}") }
            false
        }
    }

    private fun maybeUpdate() {
        val prefs = app.getSharedPreferences("grab", Context.MODE_PRIVATE)
        val last = prefs.getLong("updated", 0)
        if (System.currentTimeMillis() - last < 7L * 24 * 3600 * 1000) return
        scope.launch(Dispatchers.IO) {
            try {
                YoutubeDL.getInstance().updateYoutubeDL(app, YoutubeDL.UpdateChannel.STABLE)
                prefs.edit().putLong("updated", System.currentTimeMillis()).apply()
            } catch (_: Throwable) {
                // No internet or GitHub unreachable: try again next time.
            }
        }
    }

    // --------------------------------------------------------------- commands

    fun setWhere(where: String) = ui.update { if (it.stage in listOf(GStage.Idle, GStage.Preview, GStage.Error)) it.copy(where = where) else it }

    fun setQuality(q: String) = ui.update { it.copy(quality = q) }

    fun reset() {
        ui.update { GrabUi(where = it.where, quality = it.quality, ready = it.ready) }
    }

    /** Some text arrived (pasted, shared or typed): find the link and look it up. */
    fun start(context: Context, text: String) {
        attach(context)
        val found = BeamCore.grabLink(text)?.let { JSONObject(it) }
        val raw = Regex("https?://\\S+").find(text)?.value
        val (link, site) = when {
            found != null -> found.getString("link") to found.getString("site")
            raw != null && anyLinkAllowed(context) -> raw to null
            raw != null -> return fail("Grab works with Instagram, TikTok, X, Threads and Facebook links.")
            else -> return fail("That isn't a link. In the app, tap Share → Copy link, then paste it here.")
        }
        val current = ui.value
        ui.value = GrabUi(stage = GStage.Reading, link = link, site = site, where = current.where, quality = current.quality, ready = current.ready)
        scope.launch {
            delay(800)
            if (ui.value.link != link) return@launch
            ui.update { it.copy(stage = GStage.Scanning, title = "Finding the video…") }
            val began = System.currentTimeMillis()
            val result = runCatching { probe(link) }
            delay((1800 - (System.currentTimeMillis() - began)).coerceAtLeast(0))
            if (ui.value.link != link) return@launch
            result.fold(
                onSuccess = { p -> ui.update { it.copy(stage = GStage.Preview, title = p.title, uploader = p.uploader, duration = p.duration, thumb = p.thumb, sizes = p.sizes, note = null) } },
                onFailure = { e ->
                    if (ui.value.where == "laptop") {
                        // The laptop has its own yt-dlp and may still manage; let it try.
                        ui.update { it.copy(stage = GStage.Preview, title = "${SITE_NAMES[site] ?: "Video"} video", note = "No preview on the phone. The laptop will try.") }
                    } else {
                        fail(friendly(e.message ?: ""))
                    }
                },
            )
        }
    }

    fun grab(context: Context, laptopId: String?) {
        val s = ui.value
        if (s.stage != GStage.Preview) return
        if (s.where == "laptop") {
            val id = laptopId ?: return fail("Pair your laptop first, on the same Wi-Fi or hotspot.")
            val err = BeamCore.grabOn(id, s.link, s.quality)
            if (err != null) return fail(err)
            ui.update { it.copy(stage = GStage.Downloading, phase = "download", done = 0, total = 0, fraction = 0f) }
            return
        }
        ui.update { it.copy(stage = GStage.Downloading, phase = "download", done = 0, total = 0, fraction = 0f, speed = 0) }
        scope.launch(Dispatchers.IO) {
            val job = "grab-${++counter}"
            processId = job
            try {
                ensureReady() || throw IllegalStateException(ui.value.note ?: "Grab isn't ready.")
                val dir = File(context.cacheDir, "grab/$job").apply { mkdirs() }
                val request = YoutubeDLRequest(s.link).apply {
                    addOption("-f", format(s.quality))
                    addOption("-o", File(dir, "%(title).60B [%(id)s].%(ext)s").absolutePath)
                    addOption("--no-playlist")
                    addOption("--no-mtime")
                    addOption("--newline")
                }
                val estimate = s.sizes[s.quality] ?: 0L
                YoutubeDL.getInstance().execute(request, job) { percent, _, line ->
                    val p = (percent / 100f).coerceIn(0f, 1f)
                    val speed = parseSpeed(line)
                    ui.update { if (it.stage == GStage.Downloading) it.copy(fraction = p, done = (estimate * p).toLong(), total = estimate, speed = speed ?: it.speed) else it }
                }
                val file = dir.listFiles()?.filter { it.isFile && !it.name.endsWith(".part") && !it.name.endsWith(".ytdl") }?.maxByOrNull { it.length() }
                    ?: throw IllegalStateException("The download finished but no file was saved.")
                val size = file.length()
                val uri = saveToGallery(context, file)
                dir.deleteRecursively()
                finished(file.name, uri, size, s.site, null)
            } catch (e: YoutubeDL.CanceledException) {
                reset()
            } catch (e: Throwable) {
                fail(friendly(e.message ?: e.toString()))
            } finally {
                processId = null
            }
        }
    }

    fun cancel() {
        processId?.let { YoutubeDL.getInstance().destroyProcessById(it) }
    }

    /** `grab` events from the engine, for "Download on: Laptop". */
    fun onEngineEvent(o: JSONObject) {
        if (o.optString("origin") != "remote") return
        when (o.optString("stage")) {
            "fetch" -> ui.update { if (it.stage == GStage.Downloading) it.copy(phase = "download", note = "${o.optString("peer")} is finding the video…") else it }
            "download", "transfer" -> {
                val done = o.optLong("done")
                val total = o.optLong("total")
                ui.update {
                    if (it.stage != GStage.Downloading) it
                    else it.copy(
                        phase = o.optString("stage"),
                        done = done, total = total, speed = o.optLong("speed"),
                        fraction = if (total > 0) (done.toFloat() / total).coerceIn(0f, 1f) else it.fraction,
                        note = if (o.optString("stage") == "transfer") "Beaming it over from ${o.optString("peer")}" else "${o.optString("peer")} is grabbing it",
                    )
                }
            }
            "done" -> finished(o.optString("name"), o.optString("path"), o.optLong("size"), o.optString("site").ifEmpty { null }, o.optString("peer").ifEmpty { null })
            "error" -> fail(o.optString("message").ifEmpty { "The laptop couldn't grab it." })
        }
    }

    // ---------------------------------------------------------------- helpers

    private fun finished(name: String, uri: String, size: Long, site: String?, via: String?) {
        ui.update { it.copy(stage = GStage.Stashing, fraction = 1f, savedName = name, savedUri = uri, savedSize = size, note = null) }
        val item = GrabbedItem(name, uri, size, site ?: "", System.currentTimeMillis() / 1000, via)
        recent.update { (listOf(item) + it).take(30) }
        saveRecent()
        scope.launch {
            delay(850)
            ui.update { if (it.stage == GStage.Stashing) it.copy(stage = GStage.Done) else it }
        }
    }

    private fun fail(message: String) {
        ui.update { it.copy(stage = GStage.Error, message = message) }
    }

    private class Probed(val title: String, val uploader: String?, val duration: Double?, val thumb: ImageBitmap?, val sizes: Map<String, Long>)

    private suspend fun probe(link: String): Probed {
        check(ensureReady()) { ui.value.note ?: "Grab isn't ready." }
        val request = YoutubeDLRequest(link).apply {
            addOption("--dump-single-json")
            addOption("--no-playlist")
            addOption("--skip-download")
        }
        val out = YoutubeDL.getInstance().execute(request, null, null).out
        val v = JSONObject(out.substring(out.indexOf('{')))
        val formats = v.optJSONArray("formats") ?: JSONArray()
        fun size(f: JSONObject) = f.optLong("filesize").takeIf { it > 0 } ?: f.optLong("filesize_approx").takeIf { it > 0 }
        fun has(f: JSONObject, k: String) = f.optString(k, "none").let { it.isNotEmpty() && it != "none" }
        val all = (0 until formats.length()).map { formats.getJSONObject(it) }
        fun bestUnder(max: Int) = all.filter { has(it, "vcodec") && has(it, "acodec") && it.optInt("height") in 1..max }.maxByOrNull { it.optInt("height") }?.let(::size)
        val sizes = buildMap {
            (bestUnder(1080) ?: v.optLong("filesize").takeIf { it > 0 } ?: v.optLong("filesize_approx").takeIf { it > 0 })?.let { put("hd", it) }
            bestUnder(720)?.let { put("sd", it) }
            all.filter { has(it, "acodec") && !has(it, "vcodec") }.mapNotNull(::size).maxOrNull()?.let { put("audio", it) }
        }
        val thumb = v.optString("thumbnail").takeIf { it.startsWith("https://") }?.let { fetchImage(it) }
        val title = (v.optString("title").ifEmpty { v.optString("description") }).ifEmpty { "Video" }.take(140)
        val uploader = v.optString("uploader").ifEmpty { v.optString("channel") }.ifEmpty { null }
        val duration = v.optDouble("duration").takeIf { !it.isNaN() && it > 0 }
        return Probed(title, uploader, duration, thumb, sizes)
    }

    private fun fetchImage(url: String): ImageBitmap? = try {
        val c = URL(url).openConnection() as HttpURLConnection
        c.connectTimeout = 8000
        c.readTimeout = 8000
        c.setRequestProperty("User-Agent", "Mozilla/5.0 (Linux; Android) Beam")
        c.inputStream.use { BitmapFactory.decodeStream(it) }?.asImageBitmap()
    } catch (_: Throwable) {
        null
    }

    /** Without ffmpeg on the phone, pick versions that come as one file. */
    private fun format(q: String) = when (q) {
        "sd" -> "b[height<=720][ext=mp4]/b[height<=720]/b[ext=mp4]/b"
        "audio" -> "ba[ext=m4a]/ba/b"
        else -> "b[height<=1080][ext=mp4]/b[height<=1080]/b[ext=mp4]/b"
    }

    private val SPEED = Regex("at\\s+([0-9.]+)\\s*([KMG]i?)B/s")

    private fun parseSpeed(line: String): Long? {
        val m = SPEED.find(line) ?: return null
        val n = m.groupValues[1].toDoubleOrNull() ?: return null
        val mult = when (m.groupValues[2].first()) { 'K' -> 1024.0; 'M' -> 1024.0 * 1024; 'G' -> 1024.0 * 1024 * 1024; else -> 1.0 }
        return (n * mult).toLong()
    }

    fun friendly(err: String): String {
        val l = err.lowercase()
        return when {
            "private" in l -> "This video is private, so Beam can't grab it."
            "login" in l || "log in" in l || "sign in" in l || "cookies" in l -> "This video needs a login to watch, so Beam can't grab it."
            "not available" in l || "unavailable" in l || "404" in l || "removed" in l -> "This video isn't available any more."
            "429" in l || "rate-limit" in l || "rate limit" in l -> "The site is limiting downloads right now. Try again in a few minutes."
            "no video" in l -> "That post doesn't have a video."
            "unable to download" in l || "timed out" in l || "network" in l || "resolve" in l || "connection" in l -> "Couldn't reach the site. Check your internet and try again."
            else -> "Couldn't grab it: " + (err.lines().lastOrNull { "ERROR" in it } ?: err.lines().lastOrNull { it.isNotBlank() } ?: "unknown error").removePrefix("ERROR:").trim().take(160)
        }
    }

    /** Move a grabbed file into the Gallery (video) or Music (audio). Returns its content URI. */
    fun saveToGallery(context: Context, src: File): String {
        val mime = Beam.mimeOf(src.name)
        val audio = mime.startsWith("audio/")
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val collection = if (audio) MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            else MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, src.name)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, (if (audio) Environment.DIRECTORY_MUSIC else Environment.DIRECTORY_MOVIES) + "/Beam")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val resolver = context.contentResolver
            val uri = resolver.insert(collection, values) ?: throw IllegalStateException("Android didn't let Beam save the video.")
            resolver.openOutputStream(uri)?.use { out -> src.inputStream().use { it.copyTo(out, 256 * 1024) } }
            values.clear()
            values.put(MediaStore.MediaColumns.IS_PENDING, 0)
            resolver.update(uri, values, null, null)
            src.delete()
            uri.toString()
        } else {
            @Suppress("DEPRECATION")
            val dir = File(Environment.getExternalStoragePublicDirectory(if (audio) Environment.DIRECTORY_MUSIC else Environment.DIRECTORY_MOVIES), "Beam")
            dir.mkdirs()
            var dest = File(dir, src.name)
            var n = 1
            while (dest.exists()) dest = File(dir, "${src.nameWithoutExtension} (${n++}).${src.extension}")
            src.copyTo(dest)
            src.delete()
            MediaScannerConnection.scanFile(context, arrayOf(dest.path), null, null)
            dest.path
        }
    }

    private fun loadRecent(): List<GrabbedItem> = try {
        val arr = JSONArray(app.getSharedPreferences("grab", Context.MODE_PRIVATE).getString("recent", "[]"))
        (0 until arr.length()).map {
            val o = arr.getJSONObject(it)
            GrabbedItem(o.getString("name"), o.getString("uri"), o.optLong("size"), o.optString("site"), o.optLong("at"), o.optString("via").ifEmpty { null })
        }
    } catch (_: Throwable) {
        emptyList()
    }

    private fun saveRecent() {
        val arr = JSONArray()
        recent.value.forEach { arr.put(JSONObject().put("name", it.name).put("uri", it.uri).put("size", it.size).put("site", it.site).put("at", it.at).put("via", it.via ?: "")) }
        app.getSharedPreferences("grab", Context.MODE_PRIVATE).edit().putString("recent", arr.toString()).apply()
    }
}
