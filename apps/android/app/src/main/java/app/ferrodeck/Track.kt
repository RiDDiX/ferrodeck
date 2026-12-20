package app.ferrodeck

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.Closeable
import java.io.File
import java.io.IOException

internal data class Tags(
    val title: String,
    val artist: String = "",
    val album: String = "",
    val details: String = "",
    val cover: Bitmap? = null,
)

internal fun artwork(data: ByteArray, maxSide: Int = 640): Bitmap? {
    if (data.size > 2 * 1024 * 1024) return null
    val opts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(data, 0, data.size, opts)
    val side = maxOf(opts.outWidth, opts.outHeight)
    if (side !in 1..4096) return null
    opts.inJustDecodeBounds = false
    while (side / opts.inSampleSize > maxSide) opts.inSampleSize *= 2
    return BitmapFactory.decodeByteArray(data, 0, data.size, opts)
}

internal class Track(val path: String, private val owner: Closeable) : Closeable {
    override fun close() = owner.close()

    fun tags(context: Context, uri: Uri): Tags {
        val name = runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { if (it.moveToFirst()) it.getString(0) else null }
        }.getOrNull()?.takeIf { it.isNotBlank() } ?: context.getString(R.string.unknown_track)
        val reader = MediaMetadataRetriever()
        return try {
            reader.setDataSource(path)
            fun tag(key: Int) = reader.extractMetadata(key)?.trim().orEmpty()
            val details = listOf(
                tag(MediaMetadataRetriever.METADATA_KEY_CD_TRACK_NUMBER),
                tag(MediaMetadataRetriever.METADATA_KEY_YEAR),
                tag(MediaMetadataRetriever.METADATA_KEY_GENRE),
                tag(MediaMetadataRetriever.METADATA_KEY_MIMETYPE).substringAfter('/').uppercase(),
                tag(MediaMetadataRetriever.METADATA_KEY_BITRATE).toIntOrNull()?.let { context.getString(R.string.bitrate, it / 1000) }.orEmpty(),
            ).filter(String::isNotBlank).joinToString("  ·  ")
            Tags(
                tag(MediaMetadataRetriever.METADATA_KEY_TITLE).ifBlank { name },
                tag(MediaMetadataRetriever.METADATA_KEY_ARTIST),
                tag(MediaMetadataRetriever.METADATA_KEY_ALBUM),
                details, reader.embeddedPicture?.let(::artwork),
            )
        } catch (_: RuntimeException) {
            Tags(name)
        } finally {
            reader.release()
        }
    }

    companion object {
        fun open(context: Context, uri: Uri): Track {
            val resolver = context.contentResolver
            val fd = try {
                resolver.openFileDescriptor(uri, "r")
            } catch (_: IOException) {
                null
            }
            // Keep the descriptor open so the decoder can seek in regular files.
            if (fd != null) {
                val path = File("/proc/self/fd/${fd.fd}")
                if (path.isFile && path.canRead()) return Track(path.path, fd)
            }

            // Pipes and virtual documents need a seekable copy.
            val input = if (fd != null) ParcelFileDescriptor.AutoCloseInputStream(fd)
                else resolver.openInputStream(uri) ?: throw PlayerFailure(R.string.file_unavailable)
            return input.use {
                val file = File.createTempFile("track-", ".audio", context.cacheDir)
                try {
                    file.outputStream().use { out ->
                        val buffer = ByteArray(32 * 1024)
                        var total = 0L
                        while (true) {
                            if (Thread.currentThread().isInterrupted) throw InterruptedException()
                            val n = input.read(buffer)
                            if (n < 0) break
                            total += n
                            if (total > 256L * 1024 * 1024) throw PlayerFailure(R.string.file_too_large)
                            out.write(buffer, 0, n)
                        }
                    }
                    Track(file.path, Closeable { file.delete() })
                } catch (e: Exception) {
                    file.delete()
                    throw e
                }
            }
        }
    }
}
