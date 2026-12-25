package dev.kepik.mobile.ui.sessions

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.components.KepikButton
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun NewSessionSheet(
  knownProjects: List<String>,
  creating: Boolean,
  error: String?,
  onClearError: () -> Unit,
  onCreate: (cwd: String, model: String?) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val colors = MaterialTheme.colorScheme
  val isFrench = LocalConfiguration.current.locales[0]?.language == "fr"

  var cwd by rememberSaveable { mutableStateOf(knownProjects.firstOrNull().orEmpty()) }
  var model by rememberSaveable { mutableStateOf("") }

  val submit: () -> Unit = {
    val trimmedCwd = cwd.trim()
    if (trimmedCwd.isNotEmpty() && !creating) {
      onCreate(trimmedCwd, model.trim().ifBlank { null })
    }
  }

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    modifier = modifier,
    shape = KepikShapes.Sheet,
    containerColor = colors.surfaceContainer,
    dragHandle = { BottomSheetDefaults.DragHandle() },
  ) {
    Column(
      modifier =
        Modifier.fillMaxWidth()
          .verticalScroll(rememberScrollState())
          .imePadding()
          .navigationBarsPadding()
          .padding(horizontal = KepikSpacing.Space300)
          .padding(bottom = KepikSpacing.Space300),
      verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space200),
    ) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = stringResource(R.string.new_session_title),
          style = MaterialTheme.typography.headlineSmall,
          color = colors.onSurface,
          modifier = Modifier.weight(1f),
        )
        IconButton(onClick = onDismiss) {
          Icon(
            imageVector = KepikGlyphs.Close,
            contentDescription = stringResource(R.string.action_close),
            modifier = Modifier.size(20.dp),
          )
        }
      }

      if (knownProjects.isNotEmpty()) {
        Surface(
          shape = KepikShapes.LargeIncreased,
          color = colors.surfaceContainerLow,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(
            modifier = Modifier.padding(KepikSpacing.Space200),
            verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
          ) {
            Text(
              text = if (isFrench) "Projets récents" else "Recent folders",
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurfaceVariant,
            )
            FlowRow(
              horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
              verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space50),
            ) {
              knownProjects.forEach { projectPath ->
                val selected = cwd.trim() == projectPath
                FilterChip(
                  selected = selected,
                  onClick = {
                    cwd = projectPath
                    if (error != null) onClearError()
                  },
                  enabled = !creating,
                  shape = KepikShapes.Chip,
                  colors =
                    FilterChipDefaults.filterChipColors(
                      selectedContainerColor = colors.secondaryContainer,
                      selectedLabelColor = colors.onSecondaryContainer,
                    ),
                  leadingIcon =
                    if (selected) {
                      {
                        Icon(
                          imageVector = KepikGlyphs.Check,
                          contentDescription = null,
                          modifier = Modifier.size(16.dp),
                        )
                      }
                    } else {
                      {
                        Icon(
                          imageVector = KepikGlyphs.Folder,
                          contentDescription = null,
                          modifier = Modifier.size(16.dp),
                        )
                      }
                    },
                  label = {
                    Text(
                      text = projectName(projectPath),
                      maxLines = 1,
                      overflow = TextOverflow.Ellipsis,
                    )
                  },
                )
              }
            }
          }
        }
      }

      Surface(
        shape = KepikShapes.LargeIncreased,
        color = colors.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(KepikSpacing.Space200),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
        ) {
          OutlinedTextField(
            value = cwd,
            onValueChange = {
              cwd = it
              if (error != null) onClearError()
            },
            modifier = Modifier.fillMaxWidth(),
            label = { Text(stringResource(R.string.new_session_directory_label)) },
            placeholder = { Text(stringResource(R.string.new_session_directory_placeholder)) },
            leadingIcon = {
              Icon(
                imageVector = KepikGlyphs.Folder,
                contentDescription = null,
                modifier = Modifier.size(20.dp),
              )
            },
            supportingText =
              remember(cwd) {
                cwd.trim().takeIf { it.isNotEmpty() }?.let { path ->
                  { Text(text = compactPath(path), maxLines = 1, overflow = TextOverflow.Ellipsis) }
                }
              },
            singleLine = true,
            enabled = !creating,
            shape = KepikShapes.Field,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Next),
          )

          OutlinedTextField(
            value = model,
            onValueChange = {
              model = it
              if (error != null) onClearError()
            },
            modifier = Modifier.fillMaxWidth(),
            label = { Text(stringResource(R.string.new_session_model_label)) },
            placeholder = {
              Text(if (isFrench) "Modèle par défaut (optionnel)" else "Default model (optional)")
            },
            leadingIcon = {
              Icon(
                imageVector = KepikGlyphs.Sparkles,
                contentDescription = null,
                modifier = Modifier.size(20.dp),
              )
            },
            singleLine = true,
            enabled = !creating,
            shape = KepikShapes.Field,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { submit() }),
          )
        }
      }

      AnimatedVisibility(
        visible = error != null,
        enter =
          fadeIn(animationSpec = KepikMotion.DefaultEffects) +
            expandVertically(animationSpec = KepikMotion.expand<IntSize>()),
      ) {
        Surface(
          shape = KepikShapes.CardSmall,
          color = colors.errorContainer,
          contentColor = colors.onErrorContainer,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.padding(KepikSpacing.Space175),
            horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Icon(
              imageVector = KepikGlyphs.Warning,
              contentDescription = null,
              modifier = Modifier.size(18.dp),
            )
            Text(
              text = error.orEmpty(),
              style = MaterialTheme.typography.bodySmall,
              modifier = Modifier.weight(1f),
            )
          }
        }
      }

      KepikButton(
        label =
          if (creating) stringResource(R.string.new_session_creating)
          else stringResource(R.string.new_session_create),
        onClick = submit,
        loading = creating,
        enabled = cwd.trim().isNotEmpty() && !creating,
        icon = {
          Icon(
            imageVector = KepikGlyphs.Add,
            contentDescription = null,
            modifier = Modifier.size(18.dp),
          )
        },
        modifier = Modifier.fillMaxWidth(),
      )
    }
  }
}
