package io.github.callamgraham.imago

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.Uri
import android.provider.MediaStore
import android.provider.MediaStore.Files.FileColumns
import android.util.Log
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.time.Instant
import java.time.ZoneId
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.imago_ffi.ImagoException
import uniffi.imago_ffi.LocalFile

/** Photos and videos on the phone that may be backed up, the newest first. */
fun localFiles(context: Context, allFolders: Boolean): List<LocalFile> {
    val volume = MediaStore.VOLUME_EXTERNAL
    val columns = arrayOf(FileColumns._ID, FileColumns.DISPLAY_NAME, FileColumns.SIZE, FileColumns.DATE_MODIFIED)
    val kinds = "${FileColumns.MEDIA_TYPE} IN (${FileColumns.MEDIA_TYPE_IMAGE}, ${FileColumns.MEDIA_TYPE_VIDEO})"
    val camera = if (allFolders) "" else " AND ${FileColumns.RELATIVE_PATH} LIKE 'DCIM/%'"
    val found = mutableListOf<LocalFile>()
    context.contentResolver.query(
        MediaStore.Files.getContentUri(volume), columns, kinds + camera, null, "${FileColumns.DATE_MODIFIED} DESC",
    )?.use { rows ->
        while (rows.moveToNext()) {
            val id = rows.getLong(0)
            found += LocalFile(id.toString(), rows.getString(1) ?: "$id", rows.getLong(2), rows.getLong(3) * 1000)
        }
    }
    return found
}

fun mayReadPhotos(context: Context): Boolean =
    listOf(android.Manifest.permission.READ_MEDIA_IMAGES, android.Manifest.permission.READ_MEDIA_VIDEO)
        .all { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

/** Sends what is not on the server yet. Which that is, and the sending, is up to the Rust core. */
class BackupWorker(context: Context, parameters: WorkerParameters) : CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val imago = (applicationContext as ImagoApp).imago
        val settings = Settings(applicationContext)
        if (!settings.backUp || imago.connection() == null || !mayReadPhotos(applicationContext)) {
            return@withContext Result.success()
        }
        val waiting = imago.notBackedUp(localFiles(applicationContext, settings.allFolders))
        if (waiting.isEmpty()) return@withContext Result.success()

        // Without a notification it may run for ten minutes at a time, and goes on
        // later; Android does not always allow one to work in the background.
        try {
            setForeground(foreground(0, waiting.size))
        } catch (e: IllegalStateException) {
            Log.i(TAG, "in the background only: ${e.message}")
        }
        var refused = 0
        waiting.forEachIndexed { index, file ->
            setProgress(workDataOf(DONE to index, TOTAL to waiting.size))
            if (index % 10 == 0 && index > 0) {
                applicationContext.getSystemService(NotificationManager::class.java)
                    .notify(NOTIFICATION, notification(index, waiting.size))
            }
            try {
                val offset = ZoneId.systemDefault().rules.getOffset(Instant.ofEpochMilli(file.modifiedMs))
                imago.backUp(file, open(file), offset.totalSeconds * 1000L)
            } catch (e: ImagoException.Unreachable) {
                return@withContext Result.retry()
            } catch (e: ImagoException.SignedOut) {
                return@withContext Result.failure()
            } catch (e: ImagoException) {
                // About this file; the others can still be sent.
                refused++
                Log.w(TAG, "${file.name}: ${e.message}")
            } catch (e: java.io.IOException) {
                refused++
                Log.w(TAG, "${file.name}: ${e.message}")
            }
        }
        Result.success(workDataOf(REFUSED to refused))
    }

    /** A descriptor that belongs to whoever gets it. */
    private fun open(file: LocalFile): Int {
        var uri: Uri = ContentUris.withAppendedId(
            MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL), file.key.toLong(),
        )
        val location = android.Manifest.permission.ACCESS_MEDIA_LOCATION
        if (applicationContext.checkSelfPermission(location) == PackageManager.PERMISSION_GRANTED) {
            // The file as it is, and not without the place it was taken.
            uri = MediaStore.setRequireOriginal(uri)
        }
        val opened = try {
            applicationContext.contentResolver.openFileDescriptor(uri, "r")
        } catch (e: SecurityException) {
            throw java.io.IOException(e)
        }
        return opened?.detachFd() ?: throw java.io.IOException("it cannot be opened")
    }

    override suspend fun getForegroundInfo(): ForegroundInfo = foreground(0, 0)

    private fun foreground(done: Int, total: Int) =
        ForegroundInfo(NOTIFICATION, notification(done, total), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)

    private fun notification(done: Int, total: Int): Notification {
        val channel = NotificationChannel(CHANNEL, "Backup", NotificationManager.IMPORTANCE_LOW)
        applicationContext.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        return Notification.Builder(applicationContext, CHANNEL)
            .setSmallIcon(R.drawable.ic_foreground)
            .setContentTitle("Backing up photos")
            .setContentText("$done of $total")
            .setProgress(total, done, total == 0)
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val TAG = "imago"
        private const val CHANNEL = "backup"
        private const val NOTIFICATION = 1
        const val NOW = "backup-now"
        private const val PERIODIC = "backup-periodic"
        const val DONE = "done"
        const val TOTAL = "total"
        const val REFUSED = "refused"

        private fun constraints(context: Context) = Constraints.Builder()
            .setRequiredNetworkType(
                if (Settings(context).mobileData) NetworkType.CONNECTED else NetworkType.UNMETERED
            )
            .build()

        /** Every few hours, for as long as backup is on. */
        fun schedule(context: Context) {
            val work = PeriodicWorkRequestBuilder<BackupWorker>(3, TimeUnit.HOURS)
                .setConstraints(constraints(context)).build()
            WorkManager.getInstance(context)
                .enqueueUniquePeriodicWork(PERIODIC, ExistingPeriodicWorkPolicy.UPDATE, work)
        }

        fun runNow(context: Context) {
            val work = OneTimeWorkRequestBuilder<BackupWorker>().setConstraints(constraints(context)).build()
            WorkManager.getInstance(context).enqueueUniqueWork(NOW, ExistingWorkPolicy.KEEP, work)
        }

        fun stop(context: Context) {
            WorkManager.getInstance(context).cancelUniqueWork(PERIODIC)
            WorkManager.getInstance(context).cancelUniqueWork(NOW)
        }
    }
}
