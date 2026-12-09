package dev.mobra.connekt.filelab

import android.content.ContentProvider
import android.content.ContentValues
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File
import java.io.FileNotFoundException

internal fun checkedName(value: String): String {
    require(value.isNotBlank() && value != "." && value != ".." &&
        value.none { it == '/' || it == '\\' || it.isISOControl() })
    return value
}

/** App-only document provider. Keeps tests off personal storage and never accepts remote paths. */
class LabDocuments : ContentProvider() {
    override fun onCreate() = true
    override fun getType(uri: Uri) = "application/octet-stream"

    private fun document(uri: Uri): File {
        val parts = uri.pathSegments
        require(parts.size == 2)
        when (parts[0]) {
            "denied" -> throw SecurityException("Not allowed")
            "missing" -> throw FileNotFoundException("No such document")
            "unsupported" -> throw UnsupportedOperationException("No write support")
            "full" -> throw FileNotFoundException("ENOSPC")
            "uri" -> Unit
            else -> throw FileNotFoundException()
        }
        val root = File(requireNotNull(context).filesDir, "test-uri")
        check(root.isDirectory || root.mkdirs())
        val file = File(root, checkedName(parts[1]))
        require(file.canonicalFile.parentFile == root.canonicalFile)
        return file
    }

    override fun query(
        uri: Uri, projection: Array<out String>?, selection: String?, args: Array<out String>?, sort: String?,
    ): MatrixCursor {
        val file = document(uri)
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(columns).apply {
            addRow(columns.map {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> file.name
                    OpenableColumns.SIZE -> file.length()
                    else -> null
                }
            })
        }
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        require(mode == "r" || mode == "wt")
        return ParcelFileDescriptor.open(document(uri), ParcelFileDescriptor.parseMode(mode))
    }

    override fun insert(uri: Uri, values: ContentValues?) = throw UnsupportedOperationException()
    override fun delete(uri: Uri, selection: String?, args: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<out String>?) = 0
}
