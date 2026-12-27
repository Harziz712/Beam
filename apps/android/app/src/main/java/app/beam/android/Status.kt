package app.beam.android

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadataRetriever
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.withContext
import java.io.File

/**
 * WhatsApp Status saver.
 *
 * WhatsApp keeps the statuses you have watched (for 24 hours) in a hidden
 * `.Statuses` folder. Since Android 11 apps can't read another app's folders
 * directly, so the user grants Beam that one folder once, through Android's
 * folder picker (the Storage Access Framework); Beam keeps that permission.
 * Saved statuses are copied into the Gallery under Pictures/Beam Status and
 * Movies/Beam Status.
 */
object Status {
    data class Source(val key: String, val label: String, val pkg: String, val newPath: String, val oldPath: String)

    val SOURCES = listOf(
        Source("whatsapp", "WhatsApp", "com.whatsapp", "Android/media/com.whatsapp/WhatsApp/Media/.Statuses", "WhatsApp/Media/.Statuses"),
        Source("business", "Business", "com.whatsapp.w4b", "Android/media/com.whatsapp.w4b/WhatsApp Business/Media/.Statuses", "WhatsApp Business/Media/.Statuses"),
    )

    data class Item(val uri: Uri, val name: String, val video: Boolean, val modified: Long, val size: Long)

    private const val AUTHORITY = "com.android.externalstorage.documents"
    private const val FOLDER = "Beam Status"
    private val thumbs = object : LruCache<String, ImageBitmap>(48 * 1024 * 1024) {
        override fun sizeOf(key: String, value: ImageBitmap) = value.width * value.height * 4
    }

    /** Names already saved (so the grid can mark them). */
    val saved = MutableStateFlow<Set<String>>(emptySet())

    private fun prefs(c: Context) = c.getSharedPreferences("status", Context.MODE_PRIVATE)

    fun load(c: Context) {
        saved.value = prefs(c).getStringSet("saved", emptySet())!!.toSet()
    }

    fun installed(c: Context, s: Source): Boolean = runCatching {
        c.packageManager.getPackageInfo(s.pkg, 0)
        true
    }.getOrDefault(false)

    /** The folder the user granted for [s], if Android still honours the grant. */
    fun granted(c: Context, s: Source): Uri? {
        val tree = prefs(c).getString("tree_${s.key}", null)?.let(Uri::parse) ?: return null
        val ok = c.contentResolver.persistedUriPermissions.any { it.uri == tree && it.isReadPermission }
        return if (ok) tree else null
    }

    /** The picker, opened right at WhatsApp's status folder. */
    fun pickIntent(s: Source): Intent {
        val path = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) s.newPath else s.oldPath
        val start = DocumentsContract.buildDocumentUri(AUTHORITY, "primary:$path")
        return Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            putExtra(DocumentsContract.EXTRA_INITIAL_URI, start)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
    }

    /**
     * The user picked [tree]. Keep the permission; if they picked a folder above
     * `.Statuses` (WhatsApp, Media…), Beam finds `.Statuses` inside it.
     * Returns null on success, or a sentence.
     */
    fun accept(c: Context, s: Source, tree: Uri): String? {
        runCatching { c.contentResolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
            .onFailure { return "Android didn't keep the permission. Try again." }
        val root = DocumentsContract.getTreeDocumentId(tree)
        val statuses = if (root.trimEnd('/').endsWith(".Statuses")) root else findStatuses(c, tree, root, 0)
            ?: return "That folder has no WhatsApp statuses in it. Pick the .Statuses folder (WhatsApp › Media › .Statuses)."
        prefs(c).edit().putString("tree_${s.key}", tree.toString()).putString("doc_${s.key}", statuses).apply()
        return null
    }

    private fun findStatuses(c: Context, tree: Uri, doc: String, depth: Int): String? {
        if (depth > 4) return null
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, doc)
        val dirs = ArrayList<Pair<String, String>>()
        c.contentResolver.query(children, arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE), null, null, null)?.use { cur ->
            while (cur.moveToNext()) {
                if (cur.getString(2) == DocumentsContract.Document.MIME_TYPE_DIR) dirs += cur.getString(0) to cur.getString(1)
            }
        }
        dirs.firstOrNull { it.second == ".Statuses" }?.let { return it.first }
        val next = dirs.filter { it.second in listOf("WhatsApp", "WhatsApp Business", "Media", "com.whatsapp", "com.whatsapp.w4b") }
        for ((id, _) in next) findStatuses(c, tree, id, depth + 1)?.let { return it }
        return null
    }

    /** The statuses in the granted folder, newest first. */
    suspend fun list(c: Context, s: Source): List<Item> = withContext(Dispatchers.IO) {
        val tree = granted(c, s) ?: return@withContext emptyList()
        val doc = prefs(c).getString("doc_${s.key}", null) ?: DocumentsContract.getTreeDocumentId(tree)
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, doc)
        val out = ArrayList<Item>()
        runCatching {
            c.contentResolver.query(
                children,
                arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                    DocumentsContract.Document.COLUMN_MIME_TYPE, DocumentsContract.Document.COLUMN_LAST_MODIFIED, DocumentsContract.Document.COLUMN_SIZE,
                ),
                null, null, null,
            )?.use { cur ->
                while (cur.moveToNext()) {
                    val name = cur.getString(1) ?: continue
                    val mime = cur.getString(2) ?: ""
                    val lower = name.lowercase()
                    val video = mime.startsWith("video/") || lower.endsWith(".mp4") || lower.endsWith(".3gp") || lower.endsWith(".mkv")
                    val image = mime.startsWith("image/") || lower.endsWith(".jpg") || lower.endsWith(".jpeg") || lower.endsWith(".png") || lower.endsWith(".webp")
                    if (!video && !image) continue // .nomedia and the like
                    out += Item(DocumentsContract.buildDocumentUriUsingTree(tree, cur.getString(0)), name, video, cur.getLong(3), cur.getLong(4))
                }
            }
        }
        out.sortedByDescending { it.modified }
    }

    /** A small square-ish picture for the grid (videos: a frame from the start). */
    suspend fun thumb(c: Context, item: Item, px: Int): ImageBitmap? = withContext(Dispatchers.IO) {
        thumbs.get(item.uri.toString())?.let { return@withContext it }
        val bmp: Bitmap? = runCatching {
            if (item.video) {
                MediaMetadataRetriever().run {
                    try {
                        setDataSource(c, item.uri)
                        val frame = if (Build.VERSION.SDK_INT >= 27) getScaledFrameAtTime(500_000, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, px, px) else getFrameAtTime(500_000)
                        frame
                    } finally {
                        release()
                    }
                }
            } else {
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                c.contentResolver.openInputStream(item.uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
                var sample = 1
                while (bounds.outWidth / (sample * 2) >= px && bounds.outHeight / (sample * 2) >= px) sample *= 2
                c.contentResolver.openInputStream(item.uri)?.use { BitmapFactory.decodeStream(it, null, BitmapFactory.Options().apply { inSampleSize = sample }) }
            }
        }.getOrNull()
        bmp?.asImageBitmap()?.also { thumbs.put(item.uri.toString(), it) }
    }

    /** A bigger picture for the viewer. */
    suspend fun full(c: Context, item: Item, maxPx: Int): ImageBitmap? = withContext(Dispatchers.IO) {
        runCatching {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            c.contentResolver.openInputStream(item.uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
            var sample = 1
            while (bounds.outWidth / (sample * 2) >= maxPx || bounds.outHeight / (sample * 2) >= maxPx) sample *= 2
            c.contentResolver.openInputStream(item.uri)?.use { BitmapFactory.decodeStream(it, null, BitmapFactory.Options().apply { inSampleSize = sample }) }?.asImageBitmap()
        }.getOrNull()
    }

    /** Copy into the Gallery (Pictures/Beam Status or Movies/Beam Status). Returns a sentence. */
    suspend fun save(c: Context, items: List<Item>): String = withContext(Dispatchers.IO) {
        var n = 0
        for (item in items) {
            runCatching { saveOne(c, item) }.onSuccess { n++ }
        }
        val names = saved.value + items.map { it.name }
        saved.value = names
        prefs(c).edit().putStringSet("saved", names).apply()
        when {
            n == 0 -> "Couldn't save that status."
            n == 1 -> if (items[0].video) "Saved to Gallery › Movies › Beam Status" else "Saved to Gallery › Pictures › Beam Status"
            else -> "Saved $n statuses to your Gallery (Beam Status)."
        }
    }

    private fun saveOne(c: Context, item: Item) {
        val mime = c.contentResolver.getType(item.uri) ?: Beam.mimeOf(item.name)
        val dirName = if (item.video) Environment.DIRECTORY_MOVIES else Environment.DIRECTORY_PICTURES
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val collection = if (item.video) MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            else MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, item.name)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, "$dirName/$FOLDER")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val r = c.contentResolver
            val dest = r.insert(collection, values) ?: error("no MediaStore entry")
            r.openOutputStream(dest)!!.use { out -> r.openInputStream(item.uri)!!.use { it.copyTo(out, 256 * 1024) } }
            values.clear()
            values.put(MediaStore.MediaColumns.IS_PENDING, 0)
            r.update(dest, values, null, null)
        } else {
            @Suppress("DEPRECATION")
            val dir = File(Environment.getExternalStoragePublicDirectory(dirName), FOLDER).apply { mkdirs() }
            val dest = File(dir, item.name)
            dest.outputStream().use { out -> c.contentResolver.openInputStream(item.uri)!!.use { it.copyTo(out) } }
            MediaScannerConnection.scanFile(c, arrayOf(dest.path), null, null)
        }
    }

    /** Share, or repost to WhatsApp when [pkg] is set. */
    fun share(c: Context, item: Item, pkg: String? = null) {
        val send = Intent(Intent.ACTION_SEND).apply {
            type = if (item.video) "video/*" else "image/*"
            putExtra(Intent.EXTRA_STREAM, item.uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            if (pkg != null) setPackage(pkg)
        }
        val open = if (pkg != null) send else Intent.createChooser(send, null)
        runCatching { c.startActivity(open.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            .onFailure { if (pkg != null) share(c, item) }
    }
}

/** Statuses already saved to the Gallery by Beam (its own files, so no permission needed). */
suspend fun Status.savedItems(c: Context): List<Status.Item> = withContext(Dispatchers.IO) {
    val out = ArrayList<Status.Item>()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        for ((collection, video) in listOf(
            MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY) to false,
            MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY) to true,
        )) {
            runCatching {
                c.contentResolver.query(
                    collection,
                    arrayOf(MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DISPLAY_NAME, MediaStore.MediaColumns.DATE_MODIFIED, MediaStore.MediaColumns.SIZE),
                    "${MediaStore.MediaColumns.RELATIVE_PATH} LIKE ?", arrayOf("%/Beam Status/%"),
                    null,
                )?.use { cur ->
                    while (cur.moveToNext()) {
                        out += Status.Item(android.content.ContentUris.withAppendedId(collection, cur.getLong(0)), cur.getString(1), video, cur.getLong(2) * 1000, cur.getLong(3))
                    }
                }
            }
        }
    } else {
        for ((dir, video) in listOf(Environment.DIRECTORY_PICTURES to false, Environment.DIRECTORY_MOVIES to true)) {
            @Suppress("DEPRECATION")
            File(Environment.getExternalStoragePublicDirectory(dir), "Beam Status").listFiles()?.forEach {
                out += Status.Item(Uri.fromFile(it), it.name, video, it.lastModified(), it.length())
            }
        }
    }
    out.sortedByDescending { it.modified }
}
