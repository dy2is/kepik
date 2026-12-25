package dev.kepik.mobile.data

import kotlinx.coroutines.CancellationException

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

/** Keep a successful prefix visible if a later document cannot be read or sent. */
internal suspend fun KepikApi.uploadSelection(
  sessionId: String?,
  pending: List<AttachmentItem>,
  files: List<PendingUpload>,
  onUploaded: (AttachmentItem) -> Unit,
) {
  require(files.size + pending.size <= 16) { "Attach at most 16 files per message." }
  var imageCount = pending.count { it.isImage }
  files.forEachIndexed { index, file ->
    val payload =
      try {
        file.read()
      } catch (cancelled: CancellationException) {
        throw cancelled
      } catch (_: Exception) {
        null
      } ?: error("Could not read file ${index + 1}. Select a readable image or a file up to 10 MiB.")
    if (payload.isImage) {
      imageCount++
      require(imageCount <= 6) { "Attach at most 6 images per message." }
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
    onUploaded(
      item.copy(
        id = item.id.ifBlank { item.relativePath ?: item.stagedId ?: error("Missing attachment ID.") },
        localUri = payload.localUri,
        textPreview = item.textPreview ?: payload.textPreview,
        previewBase64 = payload.dataBase64.takeIf { item.isImage },
      )
    )
  }
}
