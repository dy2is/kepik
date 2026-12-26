package dev.kepik.mobile.data

import android.content.Context
import dev.kepik.mobile.R
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

/** Reading is deferred until the previous file has finished uploading. */
fun interface PendingUpload {
  suspend fun read(): DecodedUploadPayload?
}

data class DecodedUploadPayload(
  val name: String,
  val mediaType: String,
  val dataBase64: String,
  val isImage: Boolean,
  val textPreview: String? = null,
  val localUri: String? = null,
)

/** Localized error strings for [uploadSelection]; defaults keep pure JVM tests Android-free. */
data class AttachmentUploadMessages(
  val maxFiles: String = "Attach at most 16 files per message.",
  val maxImages: String = "Attach at most 6 images per message.",
  val unreadableFile: (Int) -> String = { position ->
    "Could not read file $position. Select a readable image or a file up to 10 MiB."
  },
  val uploadFailed: String = "Attachment upload failed.",
) {
  companion object {
    val Default: AttachmentUploadMessages = AttachmentUploadMessages()

    fun fromContext(context: Context): AttachmentUploadMessages =
      AttachmentUploadMessages(
        maxFiles = context.getString(R.string.attachment_error_max_files),
        maxImages = context.getString(R.string.attachment_error_max_images),
        unreadableFile = { position ->
          context.getString(R.string.attachment_error_unreadable, position)
        },
        uploadFailed = context.getString(R.string.attachment_error_upload_failed),
      )
  }
}

/** Keep a successful prefix visible if a later document cannot be read or sent. */
internal suspend fun KepikApi.uploadSelection(
  sessionId: String?,
  pending: List<AttachmentItem>,
  files: List<PendingUpload>,
  messages: AttachmentUploadMessages = AttachmentUploadMessages.Default,
  onUploaded: (AttachmentItem) -> Unit,
) {
  require(files.size + pending.size <= 16) { messages.maxFiles }
  var imageCount = pending.count { it.isImage }
  files.forEachIndexed { index, file ->
    currentCoroutineContext().ensureActive()
    val payload =
      try {
        file.read()
      } catch (cancelled: CancellationException) {
        throw cancelled
      } catch (_: Exception) {
        null
      } ?: error(messages.unreadableFile(index + 1))
    if (payload.isImage) {
      imageCount++
      require(imageCount <= 6) { messages.maxImages }
    }
    // Before session creation the folder is still editable. Stage the upload
    // and let the daemon materialize it in the chosen workspace at send time.
    val item =
      uploadAttachment(
        sessionId = sessionId,
        cwd = null,
        name = payload.name,
        mediaType = payload.mediaType,
        dataBase64 = payload.dataBase64,
      )
    currentCoroutineContext().ensureActive()
    onUploaded(
      item.copy(
        id = item.id.ifBlank { item.relativePath ?: item.stagedId ?: error(messages.uploadFailed) },
        localUri = payload.localUri,
        textPreview = item.textPreview ?: payload.textPreview,
        previewBase64 = payload.dataBase64.takeIf { item.isImage },
      )
    )
  }
}
