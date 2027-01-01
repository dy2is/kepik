package dev.kepik.mobile.ui.workspace

import android.content.ClipData
import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import android.util.Base64
import android.util.LruCache
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.AttachmentPreviewResult
import dev.kepik.mobile.data.DecodedUploadPayload
import dev.kepik.mobile.data.PendingUpload
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import java.io.ByteArrayOutputStream
import java.nio.charset.StandardCharsets
import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val MAX_IMAGE_EDGE_PX = 1600
private const val MAX_IMAGE_UPLOAD_BYTES = 3 * 1024 * 1024
private const val MAX_FILE_UPLOAD_BYTES = 10 * 1024 * 1024
private const val TEXT_EXCERPT_LIMIT = 400

private val IMAGE_EXTENSIONS = setOf("png", "jpg", "jpeg", "webp", "gif", "bmp", "heic", "heif")
private val CODE_EXTENSIONS =
  setOf("rs", "kt", "kts", "java", "py", "ts", "tsx", "js", "jsx", "json", "toml", "yaml", "yml", "sh", "sql", "c", "cpp", "h", "go", "rb", "php", "xml", "html", "css")
private val TEXT_EXTENSIONS =
  CODE_EXTENSIONS + setOf("txt", "md", "markdown", "csv", "log", "ini", "cfg", "env", "conf")

internal fun pendingUploads(context: Context, uris: List<Uri>): List<PendingUpload> {
  val app = context.applicationContext
  return uris.map { uri -> PendingUpload { readAttachmentFromUri(app, uri) } }
}

/**
 * Reads an Android [Uri] off the main thread, downscaling images to <=1600px longest edge and
 * <=3 MiB, or reading non-image files up to 10 MiB with an optional UTF-8 text excerpt.
 */
suspend fun readAttachmentFromUri(context: Context, uri: Uri): DecodedUploadPayload? =
  withContext(Dispatchers.IO) {
    val resolver = context.contentResolver
    val name = queryDisplayName(context, uri) ?: uri.lastPathSegment ?: "attachment"
    val ext = name.substringAfterLast('.', "").lowercase(Locale.ROOT)
    val rawMime = resolver.getType(uri)?.trim()?.lowercase(Locale.ROOT)
    val isImage = rawMime?.startsWith("image/") == true || ext in IMAGE_EXTENSIONS
    val mediaType =
      rawMime?.takeIf { it.isNotBlank() }
        ?: if (isImage) {
          if (ext == "png") "image/png" else "image/jpeg"
        } else if (ext in TEXT_EXTENSIONS) {
          "text/plain"
        } else {
          "application/octet-stream"
        }

    if (isImage) {
      val decoded = decodeImageFromUri(resolver, uri, MAX_IMAGE_EDGE_PX) ?: return@withContext null

      val scaled = downscaleIfNeeded(decoded, MAX_IMAGE_EDGE_PX)
      val compressed = compressBitmap(scaled, preferPng = mediaType == "image/png")
      if (scaled !== decoded) scaled.recycle()
      decoded.recycle()

      val (bytes, finalMime) = compressed ?: return@withContext null
      val base64 = Base64.encodeToString(bytes, Base64.NO_WRAP)
      DecodedUploadPayload(
        // The daemon derives preview media types from the on-disk extension.
        name =
          if (finalMime == "image/png" && ext == "png" ||
            finalMime == "image/jpeg" && ext in setOf("jpg", "jpeg")
          ) name
          else name.substringBeforeLast('.') + if (finalMime == "image/png") ".png" else ".jpg",
        mediaType = finalMime,
        dataBase64 = base64,
        isImage = true,
        textPreview = null,
        localUri = uri.toString(),
      )
    } else {
      val bytes =
        resolver.openInputStream(uri)?.use { stream ->
          val buffer = ByteArray(16 * 1024)
          val out = ByteArrayOutputStream()
          var total = 0
          while (true) {
            val read = stream.read(buffer)
            if (read <= 0) break
            total += read
            if (total > MAX_FILE_UPLOAD_BYTES) return@withContext null
            out.write(buffer, 0, read)
          }
          out.toByteArray()
        } ?: return@withContext null

      val textLike =
        mediaType.startsWith("text/") ||
          mediaType in setOf("application/json", "application/xml", "application/javascript") ||
          ext in TEXT_EXTENSIONS
      val excerpt =
        if (textLike && !bytes.containsNullByte()) {
          String(bytes, 0, minOf(bytes.size, 2048), StandardCharsets.UTF_8)
            .take(TEXT_EXCERPT_LIMIT)
            .trim()
            .takeIf { it.isNotEmpty() }
        } else {
          null
        }

      DecodedUploadPayload(
        name = name,
        mediaType = mediaType,
        dataBase64 = Base64.encodeToString(bytes, Base64.NO_WRAP),
        isImage = false,
        textPreview = excerpt,
        localUri = uri.toString(),
      )
    }
  }

@Composable
fun ComposerAttachmentStrip(
  attachments: List<AttachmentItem>,
  uploading: Boolean,
  onRemove: ((String) -> Unit)?,
  onPreview: (AttachmentItem) -> Unit,
  modifier: Modifier = Modifier,
) {
  if (attachments.isEmpty() && !uploading) return
  val colors = MaterialTheme.colorScheme

  LazyRow(
    modifier = modifier.fillMaxWidth(),
    horizontalArrangement = Arrangement.spacedBy(8.dp),
    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
  ) {
    items(attachments, key = { it.id }) { item ->
      val remove = onRemove?.let { action -> { action(item.id) } }
      if (item.isImage) {
        ComposerImageCard(
          item = item,
          onRemove = remove,
          onPreview = { onPreview(item) },
        )
      } else {
        ComposerDocumentCard(
          item = item,
          onRemove = remove,
          onPreview = { onPreview(item) },
        )
      }
    }
    if (uploading) {
      item(key = "__uploading__") {
        Surface(
          shape = RoundedCornerShape(14.dp),
          color = colors.surfaceContainerHigh,
          border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
          modifier = Modifier.size(68.dp),
        ) {
          Box(contentAlignment = Alignment.Center) {
            CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
          }
        }
      }
    }
  }
}

@Composable
private fun ComposerImageCard(
  item: AttachmentItem,
  onRemove: (() -> Unit)?,
  onPreview: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val bitmapState by rememberAttachmentBitmap(
    cacheKey = item.id.ifBlank { item.relativePath ?: item.localUri ?: item.name },
    base64 = item.previewBase64,
    uriString = item.localUri,
  )

  Box(modifier = Modifier.size(68.dp)) {
    Surface(
      shape = RoundedCornerShape(14.dp),
      color = colors.surfaceContainerHigh,
      border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
      modifier =
        Modifier.fillMaxSize()
          .clip(RoundedCornerShape(14.dp))
          .clickable(onClick = onPreview),
    ) {
      when (val current = bitmapState) {
        is BitmapLoadState.Loaded -> {
          Image(
            bitmap = current.bitmap,
            contentDescription = item.name,
            contentScale = ContentScale.Crop,
            modifier = Modifier.fillMaxSize(),
          )
        }
        is BitmapLoadState.Loading,
        is BitmapLoadState.Failed -> {
          Box(contentAlignment = Alignment.Center) {
            KepikSymbol(
              glyph = KepikIcons.EYE,
              contentDescription = item.name,
              size = 20.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
      }
    }
    AttachmentRemoveBadge(
      onClick = onRemove,
      modifier = Modifier.align(Alignment.TopEnd).padding(4.dp),
    )
  }
}

@Composable
private fun ComposerDocumentCard(
  item: AttachmentItem,
  onRemove: (() -> Unit)?,
  onPreview: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val ext = item.name.substringAfterLast('.', "").uppercase(Locale.ROOT)
  val sizeText = formatAttachmentSize(item.sizeBytes)
  val meta =
    listOfNotNull(ext.takeIf { it.isNotBlank() }, sizeText).joinToString(" · ")
  val isCode = ext.lowercase(Locale.ROOT) in CODE_EXTENSIONS

  Box(modifier = Modifier.width(204.dp).height(68.dp)) {
    Surface(
      shape = RoundedCornerShape(14.dp),
      color = colors.surfaceContainerHigh,
      border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
      modifier =
        Modifier.fillMaxSize()
          .clip(RoundedCornerShape(14.dp))
          .clickable(onClick = onPreview),
    ) {
      Row(
        modifier = Modifier.fillMaxSize().padding(start = 10.dp, end = 28.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Surface(
          shape = RoundedCornerShape(10.dp),
          color = colors.primaryContainer,
          contentColor = colors.onPrimaryContainer,
          modifier = Modifier.size(36.dp),
        ) {
          Box(contentAlignment = Alignment.Center) {
            KepikSymbol(
              glyph = if (isCode) KepikIcons.TERMINAL else KepikIcons.DRAFT,
              contentDescription = null,
              size = 18.dp,
            )
          }
        }
        Column(
          modifier = Modifier.weight(1f),
          verticalArrangement = Arrangement.spacedBy(1.dp),
        ) {
          Text(
            text = item.name,
            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
          if (meta.isNotBlank()) {
            Text(
              text = meta,
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
            )
          }
          item.textPreview?.takeIf { it.isNotBlank() }?.let { excerpt ->
            Text(
              text = excerpt.replace('\n', ' '),
              style = KepikTextStyles.CodeSmall,
              color = colors.onSurfaceVariant.copy(alpha = 0.78f),
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
            )
          }
        }
      }
    }
    AttachmentRemoveBadge(
      onClick = onRemove,
      modifier = Modifier.align(Alignment.TopEnd).padding(4.dp),
    )
  }
}

@Composable
private fun AttachmentRemoveBadge(
  onClick: (() -> Unit)?,
  modifier: Modifier = Modifier,
) {
  if (onClick == null) return
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.inverseSurface,
    contentColor = colors.inverseOnSurface,
    modifier =
      modifier
        .size(22.dp)
        .clip(CircleShape)
        .clickable(onClick = onClick),
  ) {
    Box(contentAlignment = Alignment.Center) {
      KepikSymbol(
        glyph = KepikIcons.X,
        contentDescription = stringResource(R.string.attachment_remove),
        size = 13.dp,
      )
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun UserBubbleAttachments(
  attachments: List<AttachmentItem>,
  onPreview: (AttachmentItem) -> Unit,
  modifier: Modifier = Modifier,
  loadPreview: (suspend (String) -> AttachmentPreviewResult?)? = null,
) {
  if (attachments.isEmpty()) return
  val colors = MaterialTheme.colorScheme

  FlowRow(
    modifier = modifier,
    horizontalArrangement = Arrangement.spacedBy(8.dp),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    attachments.forEach { item ->
      if (item.isImage) {
        val bitmapState by rememberAttachmentBitmap(
          cacheKey = item.relativePath?.takeIf { it.isNotBlank() } ?: item.id.ifBlank { item.localUri ?: item.name },
          base64 = item.previewBase64,
          uriString = item.localUri,
          loadPreview = loadPreview,
          remotePath = item.relativePath,
        )
        Surface(
          shape = RoundedCornerShape(14.dp),
          color = colors.surfaceContainerHigh,
          border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
          modifier =
            Modifier.size(88.dp)
              .clip(RoundedCornerShape(14.dp))
              .clickable { onPreview(item) },
        ) {
          when (val current = bitmapState) {
            is BitmapLoadState.Loaded -> {
              Image(
                bitmap = current.bitmap,
                contentDescription = item.name,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
              )
            }
            is BitmapLoadState.Loading,
            is BitmapLoadState.Failed -> {
              Box(contentAlignment = Alignment.Center) {
                KepikSymbol(
                  glyph = KepikIcons.EYE,
                  contentDescription = item.name,
                  size = 22.dp,
                  tint = colors.onSurfaceVariant,
                )
              }
            }
          }
        }
      } else {
        val ext = item.name.substringAfterLast('.', "").uppercase(Locale.ROOT)
        val sizeText = formatAttachmentSize(item.sizeBytes)
        val meta = listOfNotNull(ext.takeIf { it.isNotBlank() }, sizeText).joinToString(" · ")
        val isCode = ext.lowercase(Locale.ROOT) in CODE_EXTENSIONS
        Surface(
          shape = RoundedCornerShape(12.dp),
          color = colors.surfaceContainerHigh,
          border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
          modifier =
            Modifier.clip(RoundedCornerShape(12.dp))
              .clickable { onPreview(item) },
        ) {
          Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            KepikSymbol(
              glyph = if (isCode) KepikIcons.TERMINAL else KepikIcons.DRAFT,
              contentDescription = null,
              size = 16.dp,
              tint = colors.primary,
            )
            Column {
              Text(
                text = item.name,
                style = MaterialTheme.typography.labelMedium,
                color = colors.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
              if (meta.isNotBlank()) {
                Text(
                  text = meta,
                  style = MaterialTheme.typography.labelSmall,
                  color = colors.onSurfaceVariant,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
              }
            }
          }
        }
      }
    }
  }
}

@Composable
fun AttachmentPreviewDialog(
  attachment: AttachmentItem,
  loadedPreview: AttachmentPreviewResult?,
  loading: Boolean,
  onDismiss: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()
  var copied by remember { mutableStateOf(false) }

  LaunchedEffect(copied) {
    if (copied) {
      delay(1_600)
      copied = false
    }
  }

  val resolvedName = loadedPreview?.name?.takeIf { it.isNotBlank() } ?: attachment.name
  val resolvedMediaType = loadedPreview?.mediaType ?: attachment.mediaType
  val resolvedSize = loadedPreview?.sizeBytes ?: attachment.sizeBytes
  val resolvedIsImage = loadedPreview?.isImage ?: attachment.isImage
  val resolvedBase64 = loadedPreview?.dataBase64 ?: attachment.previewBase64
  val resolvedText = loadedPreview?.textPreview ?: attachment.textPreview

  val bitmapState by rememberAttachmentBitmap(
    cacheKey =
      attachment.relativePath?.takeIf { it.isNotBlank() }
        ?: attachment.id.ifBlank { attachment.localUri ?: resolvedName },
    base64 = resolvedBase64.takeIf { resolvedIsImage },
    uriString = attachment.localUri.takeIf { resolvedIsImage },
    maxEdge = MAX_IMAGE_EDGE_PX,
  )

  Dialog(
    onDismissRequest = onDismiss,
    properties = DialogProperties(usePlatformDefaultWidth = false),
  ) {
    Surface(
      shape = RoundedCornerShape(24.dp),
      color = colors.surfaceContainerLow,
      contentColor = colors.onSurface,
      modifier =
        Modifier.fillMaxWidth()
          .padding(horizontal = 16.dp, vertical = 24.dp)
          .heightIn(min = 220.dp, max = 640.dp),
    ) {
      Column(modifier = Modifier.fillMaxWidth()) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 12.dp, bottom = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          Column(modifier = Modifier.weight(1f)) {
            Text(
              text = resolvedName,
              style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold),
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
            )
            val meta =
              listOfNotNull(
                formatAttachmentSize(resolvedSize),
                resolvedMediaType.takeIf { it.isNotBlank() },
              ).joinToString(" · ")
            if (meta.isNotBlank()) {
              Text(
                text = meta,
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            }
          }
          if (!resolvedText.isNullOrBlank()) {
            IconButton(
              onClick = {
                scope.launch {
                  clipboard.setClipEntry(
                    ClipEntry(ClipData.newPlainText(resolvedName, resolvedText)),
                  )
                  copied = true
                }
              },
            ) {
              KepikSymbol(
                glyph = if (copied) KepikIcons.CHECK else KepikIcons.COPY,
                contentDescription = stringResource(R.string.action_copy),
                size = 18.dp,
                tint = if (copied) KepikTheme.colors.success else colors.onSurfaceVariant,
              )
            }
          }
          IconButton(onClick = onDismiss) {
            KepikSymbol(
              glyph = KepikIcons.X,
              contentDescription = stringResource(R.string.action_close),
              size = 20.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }

        HorizontalDivider(color = KepikTheme.colors.hairline)

        Box(
          modifier =
            Modifier.fillMaxWidth()
              .weight(1f, fill = false)
              .padding(16.dp),
          contentAlignment = Alignment.Center,
        ) {
          val currentBitmapState = bitmapState
          when {
            loading || (resolvedIsImage && currentBitmapState is BitmapLoadState.Loading) -> {
              CircularProgressIndicator(modifier = Modifier.size(28.dp), strokeWidth = 2.5.dp)
            }

            resolvedIsImage && currentBitmapState is BitmapLoadState.Loaded -> {
              Image(
                bitmap = currentBitmapState.bitmap,
                contentDescription = resolvedName,
                contentScale = ContentScale.Fit,
                modifier =
                  Modifier.fillMaxWidth()
                    .heightIn(min = 180.dp, max = 480.dp)
                    .clip(RoundedCornerShape(14.dp)),
              )
            }

            !resolvedText.isNullOrBlank() -> {
              Surface(
                shape = RoundedCornerShape(16.dp),
                color = colors.surfaceContainer,
                border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
                modifier = Modifier.fillMaxWidth().heightIn(max = 480.dp),
              ) {
                SelectionContainer {
                  Text(
                    text = resolvedText,
                    style = KepikTextStyles.Code,
                    color = colors.onSurface,
                    modifier =
                      Modifier.fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(14.dp),
                  )
                }
              }
            }

            else -> {
              Surface(
                shape = RoundedCornerShape(16.dp),
                color = colors.surfaceContainer,
                modifier = Modifier.fillMaxWidth(),
              ) {
                Row(
                  modifier = Modifier.fillMaxWidth().padding(18.dp),
                  verticalAlignment = Alignment.CenterVertically,
                  horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                  KepikSymbol(
                    glyph = KepikIcons.DRAFT,
                    contentDescription = null,
                    size = 24.dp,
                    tint = colors.primary,
                  )
                  Text(
                    text = stringResource(R.string.attachment_binary_note),
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.onSurfaceVariant,
                  )
                }
              }
            }
          }
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

private sealed interface BitmapLoadState {
  data object Loading : BitmapLoadState
  data class Loaded(val bitmap: ImageBitmap) : BitmapLoadState
  data object Failed : BitmapLoadState
}

private object AttachmentBitmapCache {
  private val cache = LruCache<String, ImageBitmap>(32)

  fun get(key: String): ImageBitmap? = synchronized(cache) { cache.get(key) }

  fun put(key: String, bitmap: ImageBitmap) {
    synchronized(cache) { cache.put(key, bitmap) }
  }
}

private fun buildBitmapCacheKey(
  cacheKey: String,
  base64: String?,
  remotePath: String?,
  uriString: String?,
  maxEdgePx: Int,
): String {
  val primary =
    when {
      !remotePath.isNullOrBlank() -> "remote:$remotePath"
      cacheKey.isNotBlank() -> "key:$cacheKey"
      !uriString.isNullOrBlank() -> "uri:$uriString"
      else -> "anon"
    }
  val dataSuffix =
    if (!base64.isNullOrBlank()) ":b64:${base64.length}:${base64.hashCode()}" else ""
  return "$primary$dataSuffix:$maxEdgePx"
}

@Composable
private fun rememberAttachmentBitmap(
  cacheKey: String,
  base64: String?,
  uriString: String?,
  loadPreview: (suspend (String) -> AttachmentPreviewResult?)? = null,
  remotePath: String? = null,
  maxEdge: Int = 320,
): State<BitmapLoadState> {
  val context = LocalContext.current
  val fullCacheKey = buildBitmapCacheKey(cacheKey, base64, remotePath, uriString, maxEdge)
  val hasSource =
    !base64.isNullOrBlank() ||
      !uriString.isNullOrBlank() ||
      (!remotePath.isNullOrBlank() && loadPreview != null)
  val state =
    remember(fullCacheKey, hasSource) {
      val cached = AttachmentBitmapCache.get(fullCacheKey)
      mutableStateOf<BitmapLoadState>(
        when {
          cached != null -> BitmapLoadState.Loaded(cached)
          !hasSource -> BitmapLoadState.Failed
          else -> BitmapLoadState.Loading
        },
      )
    }

  LaunchedEffect(fullCacheKey, hasSource, loadPreview != null) {
    if (state.value is BitmapLoadState.Loaded) return@LaunchedEffect
    val cached = AttachmentBitmapCache.get(fullCacheKey)
    if (cached != null) {
      state.value = BitmapLoadState.Loaded(cached)
      return@LaunchedEffect
    }
    if (!hasSource) {
      state.value = BitmapLoadState.Failed
      return@LaunchedEffect
    }
    state.value = BitmapLoadState.Loading
    val encoded =
      if (base64.isNullOrBlank() && uriString.isNullOrBlank() && !remotePath.isNullOrBlank()) {
        loadPreview?.invoke(remotePath)?.dataBase64
      } else {
        base64
      }
    val decoded =
      withContext(Dispatchers.IO) {
        decodeAttachmentBitmap(context, encoded, uriString, maxEdge)
      }
    if (decoded != null) {
      AttachmentBitmapCache.put(fullCacheKey, decoded)
      state.value = BitmapLoadState.Loaded(decoded)
    } else {
      state.value = BitmapLoadState.Failed
    }
  }
  return state
}

private fun decodeImageFromUri(
  resolver: ContentResolver,
  uri: Uri,
  maxEdge: Int,
): Bitmap? {
  if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
    val modernDecoded =
      runCatching {
        val source = ImageDecoder.createSource(resolver, uri)
        ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
          decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
          val width = info.size.width
          val height = info.size.height
          val longest = max(width, height)
          if (longest > maxEdge && width > 0 && height > 0) {
            val ratio = maxEdge.toFloat() / longest.toFloat()
            val targetW = (width * ratio).roundToInt().coerceAtLeast(1)
            val targetH = (height * ratio).roundToInt().coerceAtLeast(1)
            decoder.setTargetSize(targetW, targetH)
          }
        }
      }.getOrNull()
    if (modernDecoded != null) return modernDecoded
  }

  val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
  resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
  if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
  val longest = max(bounds.outWidth, bounds.outHeight)
  var sampleSize = 1
  while (longest / (sampleSize * 2) >= maxEdge) {
    sampleSize *= 2
  }
  val decodeOpts = BitmapFactory.Options().apply { inSampleSize = sampleSize }
  return resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, decodeOpts) }
}

private fun decodeAttachmentBitmap(
  context: Context,
  base64: String?,
  uriString: String?,
  maxEdge: Int,
): ImageBitmap? {
  fun sampled(decode: (BitmapFactory.Options) -> Bitmap?): Bitmap? {
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    decode(options)
    val longest = max(options.outWidth, options.outHeight)
    if (longest <= 0) return null
    options.inJustDecodeBounds = false
    options.inSampleSize = 1
    while (longest / options.inSampleSize > maxEdge) options.inSampleSize *= 2
    return decode(options)
  }
  if (!base64.isNullOrBlank()) {
    val decoded =
      runCatching {
        val raw = Base64.decode(base64, Base64.DEFAULT)
        sampled { options -> BitmapFactory.decodeByteArray(raw, 0, raw.size, options) }
      }.getOrNull()
    if (decoded != null) return decoded.asImageBitmap()
  }
  if (!uriString.isNullOrBlank()) {
    val uri = runCatching { Uri.parse(uriString) }.getOrNull() ?: return null
    val decoded =
      runCatching {
        decodeImageFromUri(context.contentResolver, uri, maxEdge)
      }.getOrNull()
    if (decoded != null) return decoded.asImageBitmap()
  }
  return null
}

private fun downscaleIfNeeded(bitmap: Bitmap, maxEdge: Int): Bitmap {
  val longest = max(bitmap.width, bitmap.height)
  if (longest <= maxEdge) return bitmap
  val ratio = maxEdge.toFloat() / longest.toFloat()
  val targetW = (bitmap.width * ratio).roundToInt().coerceAtLeast(1)
  val targetH = (bitmap.height * ratio).roundToInt().coerceAtLeast(1)
  return Bitmap.createScaledBitmap(bitmap, targetW, targetH, true)
}

private fun compressBitmap(bitmap: Bitmap, preferPng: Boolean): Pair<ByteArray, String>? {
  if (preferPng) {
    val out = ByteArrayOutputStream()
    bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
    val pngBytes = out.toByteArray()
    if (pngBytes.size <= MAX_IMAGE_UPLOAD_BYTES) {
      return pngBytes to "image/png"
    }
  }
  for (quality in intArrayOf(88, 76, 60)) {
    val out = ByteArrayOutputStream()
    bitmap.compress(Bitmap.CompressFormat.JPEG, quality, out)
    val jpgBytes = out.toByteArray()
    if (jpgBytes.size <= MAX_IMAGE_UPLOAD_BYTES) {
      return jpgBytes to "image/jpeg"
    }
  }
  return null
}

private fun queryDisplayName(context: Context, uri: Uri): String? =
  runCatching {
    context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
      if (cursor.moveToFirst()) {
        val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
        if (index >= 0) cursor.getString(index)?.takeIf { it.isNotBlank() } else null
      } else {
        null
      }
    }
  }.getOrNull()

private fun ByteArray.containsNullByte(): Boolean {
  val limit = minOf(size, 1024)
  for (i in 0 until limit) {
    if (this[i].toInt() == 0) return true
  }
  return false
}

private fun formatAttachmentSize(bytes: Long?): String? {
  if (bytes == null || bytes < 0L) return null
  val isFr = Locale.getDefault().language.equals("fr", ignoreCase = true)
  return when {
    bytes < 1024L -> if (isFr) "$bytes o" else "$bytes B"
    bytes < 1024L * 1024L -> {
      val kb = bytes / 1024f
      val unit = if (isFr) "Ko" else "KB"
      String.format(Locale.ROOT, "%.1f %s", kb, unit)
    }
    else -> {
      val mb = bytes / (1024f * 1024f)
      val unit = if (isFr) "Mo" else "MB"
      String.format(Locale.ROOT, "%.1f %s", mb, unit)
    }
  }
}
