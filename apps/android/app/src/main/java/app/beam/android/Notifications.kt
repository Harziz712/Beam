package app.beam.android

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

/** Every notification Beam shows, in one place. */
object Notifications {
    const val STATUS_ID = 1
    private const val PROGRESS_ID = 2
    private const val QUESTION_ID = 3
    private const val DONE_ID = 4

    private const val CH_STATUS = "status"
    private const val CH_TRANSFER = "transfer"
    private const val CH_QUESTION = "question"
    private const val CH_DONE = "done"

    fun createChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannels(
            listOf(
                NotificationChannel(CH_STATUS, "Ready to receive", NotificationManager.IMPORTANCE_MIN).apply {
                    description = "Shown while Beam keeps listening for your PC"
                    setShowBadge(false)
                },
                NotificationChannel(CH_TRANSFER, "Transfers in progress", NotificationManager.IMPORTANCE_LOW),
                NotificationChannel(CH_QUESTION, "Pairing and incoming files", NotificationManager.IMPORTANCE_HIGH).apply {
                    description = "When your PC wants to pair or send files"
                },
                NotificationChannel(CH_DONE, "Finished transfers", NotificationManager.IMPORTANCE_DEFAULT),
            ),
        )
    }

    private fun openApp(context: Context): PendingIntent =
        PendingIntent.getActivity(
            context, 0,
            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    fun status(context: Context) =
        NotificationCompat.Builder(context, CH_STATUS)
            .setSmallIcon(R.drawable.ic_stat_beam)
            .setContentTitle("Beam is ready")
            .setContentText("Your PC can send files to this phone")
            .setContentIntent(openApp(context))
            .addAction(
                0, "Send clipboard",
                PendingIntent.getActivity(
                    context, 5,
                    Intent(context, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_HISTORY),
                    PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()

    fun progress(context: Context, t: Transfer) {
        val title = when (t.direction) {
            "in" -> "Receiving from ${t.peer}"
            "out" -> "Sending to ${t.peer}"
            else -> "Getting files ready for ${t.peer}"
        }
        val b = NotificationCompat.Builder(context, CH_TRANSFER)
            .setSmallIcon(R.drawable.ic_stat_beam)
            .setContentTitle(title)
            .setContentIntent(openApp(context))
            .setOnlyAlertOnce(true)
            .setOngoing(true)
        if (t.direction == "prep") b.setProgress(0, 0, true)
        else b.setProgress(100, t.percent, false).setContentText("${t.file} · ${humanSize(t.done)} of ${humanSize(t.total)}")
        notify(context, PROGRESS_ID, b.build())
    }

    fun finished(context: Context, f: Finished, appVisible: Boolean) {
        NotificationManagerCompat.from(context).cancel(PROGRESS_ID)
        if (appVisible) return // the app shows it on screen
        notify(
            context, DONE_ID,
            NotificationCompat.Builder(context, CH_DONE)
                .setSmallIcon(R.drawable.ic_stat_beam)
                .setContentTitle(if (f.ok) "Beam" else "Beam: something went wrong")
                .setContentText(f.message)
                .setStyle(NotificationCompat.BigTextStyle().bigText(f.message))
                .setContentIntent(openApp(context))
                .setAutoCancel(true)
                .build(),
        )
    }

    fun question(context: Context) {
        notify(
            context, QUESTION_ID,
            NotificationCompat.Builder(context, CH_QUESTION)
                .setSmallIcon(R.drawable.ic_stat_beam)
                .setContentTitle("Your PC is asking something")
                .setContentText("Tap to pair or to accept files")
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .setContentIntent(openApp(context))
                .setAutoCancel(true)
                .build(),
        )
    }

    fun clearQuestion(context: Context) = NotificationManagerCompat.from(context).cancel(QUESTION_ID)

    private fun notify(context: Context, id: Int, n: android.app.Notification) {
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) return
        NotificationManagerCompat.from(context).notify(id, n)
    }
}
