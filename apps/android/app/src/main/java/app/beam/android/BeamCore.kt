package app.beam.android

/**
 * The shared Rust engine (`apps/android/rust`, built into `libbeam_android.so`).
 *
 * Each function here is implemented in Rust by `Java_app_beam_android_BeamCore_<name>`.
 * Functions that can fail return `null` on success, or a sentence to show the user.
 * Structured data (state, questions, progress) comes back as JSON; see [Beam] for parsing.
 */
object BeamCore {
    init {
        System.loadLibrary("beam_android")
    }

    /**
     * Start receiving and discovery. Safe to call again: later calls do nothing.
     * [grabAnyLink] is a test switch (see Grab.anyLinkAllowed); always false for people.
     * [discoveryPeers] ("ip:port,…", test builds only) also announces straight to those addresses.
     */
    external fun start(dataDir: String, inbox: String, deviceName: String, listener: BeamListener, grabAnyLink: Boolean, discoveryPeers: String): String?

    /** The current state as JSON (`{}` before [start]). */
    external fun state(): String

    /** Answer a question from an `ask` event. */
    external fun answer(id: Long, yes: Boolean)

    /** Let a PC pair with this phone for the next two minutes. */
    external fun openPairing()

    external fun closePairing()

    /** Pair with a nearby device by id, or with a typed IP address. */
    external fun pairWith(id: String?, address: String?): String?

    /** Why sending to this device can't start right now, or null if it can. */
    external fun sendTarget(id: String): String?

    /**
     * Send files. [fds] come from `ParcelFileDescriptor.detachFd()`; Rust owns and
     * closes them from here on, even when this returns an error.
     */
    external fun send(id: String, fds: IntArray, names: Array<String>): String?

    /** Unpair a device. */
    external fun forget(id: String): String?

    /** The Instagram/TikTok/X/Threads/Facebook link inside [text], as `{"link","site"}` JSON, or null. */
    external fun grabLink(text: String): String?

    /** Ask a paired device to grab [link] ("hd", "sd" or "audio") and Beam it here. Null, or why not. */
    external fun grabOn(id: String, link: String, quality: String): String?

    /** "clip_sync" or "remote_allowed". */
    external fun setSetting(name: String, on: Boolean): String?

    /** Send [text] to every paired device on the network. [explicit]: the user asked, so skip the "unchanged" check. Returns how many. */
    external fun shareClipboard(text: String, explicit: Boolean): Int

    /** Start controlling a paired PC; `remote` events report connecting/ready/denied/closed. */
    external fun remoteConnect(id: String): String?

    external fun remoteDisconnect()

    /** Watch a paired PC's screen, pictures at most [maxWidth] wide; `screen` events report progress. */
    external fun screenConnect(id: String, maxWidth: Int): String?

    external fun screenDisconnect()

    /** One remote action; see `remoteInput` in apps/android/rust/src/lib.rs for [kind]. False if not connected. */
    external fun remoteInput(kind: Int, a: Int, b: Int, text: String?): Boolean
}

/** Shorthands for [BeamCore.remoteInput]. */
object Remote {
    fun move(dx: Int, dy: Int) = BeamCore.remoteInput(1, dx, dy, null)
    fun click(button: Int = 0) = BeamCore.remoteInput(2, button, 0, null)
    fun press(button: Int, down: Boolean) = BeamCore.remoteInput(2, button, if (down) 1 else 2, null)
    fun scroll(dx: Int, dy: Int) = BeamCore.remoteInput(3, dx, dy, null)
    fun type(text: String) = BeamCore.remoteInput(4, 0, 0, text)
    fun key(name: String, mods: Int = 0) = BeamCore.remoteInput(5, 0, mods, name)
    fun combo(mods: Int, ch: Char) = BeamCore.remoteInput(5, 0, mods, "char:$ch")
    fun power(action: Int) = BeamCore.remoteInput(6, action, 0, null)
    /** Put the pointer at ([fx], [fy]), fractions 0..1 across and down the shared screen. */
    fun pointAt(fx: Float, fy: Float) = BeamCore.remoteInput(7, (fx.coerceIn(0f, 1f) * 65535).toInt(), (fy.coerceIn(0f, 1f) * 65535).toInt(), null)
    const val CTRL = 1
    const val ALT = 2
    const val SHIFT = 4
    const val WIN = 8
}

/** What the Rust engine calls back into. Called on engine threads, never the main thread. */
interface BeamListener {
    /** `state`, `ask`, `ask-closed`, `progress` or `finished`, with a JSON payload. */
    fun onEvent(name: String, json: String)

    /** A question is waiting for the user. */
    fun onAttention()

    /**
     * A file arrived at [path] ([grabbed]: a video from Grab); move it where the user
     * will find it and return its new location.
     */
    fun onFileReceived(path: String, grabbed: Boolean): String

    /** A paired PC shared its clipboard: put [text] on this phone's clipboard. */
    fun onClipboard(text: String)

    /** A picture of the PC screen being watched, as a JPEG. Called on a background thread. */
    fun onScreenFrame(jpeg: ByteArray, width: Int, height: Int)
}
