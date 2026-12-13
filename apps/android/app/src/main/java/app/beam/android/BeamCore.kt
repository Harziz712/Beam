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
     */
    external fun start(dataDir: String, inbox: String, deviceName: String, listener: BeamListener, grabAnyLink: Boolean): String?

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
}
