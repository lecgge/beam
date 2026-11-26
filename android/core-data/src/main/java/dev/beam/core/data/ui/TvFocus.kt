package dev.beam.core.data.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.unit.dp

/**
 * TV 焦点描边用的主色（产品方案 §16 / [BeamTokens]）。
 *
 * 深色主题用 [BeamTokens.DarkPrimary]，浅色用 [BeamTokens.LightPrimary]。
 */
@Composable
fun beamFocusColor(): Color {
    val background = MaterialTheme.colorScheme.background
    return if (background == BeamTokens.DarkBackground) {
        BeamTokens.DarkPrimary
    } else {
        BeamTokens.LightPrimary
    }
}

/**
 * TV（`isTv = true`）上的焦点高亮与 D-pad 确认。
 *
 * - `onFocusChanged` 画出 [beamFocusColor] 描边；
 * - [onConfirm] 非空时额外 `focusable()`，并用中心键 / Enter 确认（方向键不消费）；
 * - [onConfirm] 为空时只描边：Button、Switch、`clickable` 自己处理焦点和确认键。
 *
 * `isTv = false` 时原样返回，手机端视觉与行为不变。
 */
@Composable
fun Modifier.tvFocusTarget(
    isTv: Boolean,
    onConfirm: (() -> Unit)? = null,
): Modifier {
    if (!isTv) return this
    var focused by remember { mutableStateOf(false) }
    val color = beamFocusColor()
    // 描边跟焦点走。Button / clickable 自己已经可聚焦，这里不再套一层 focusable，
    // 否则 D-pad 会先停在外层空节点上。
    val ring = this
        .onFocusChanged { focused = it.isFocused || it.hasFocus }
        .border(
            width = if (focused) 2.dp else 0.dp,
            color = if (focused) color else Color.Transparent,
            shape = RoundedCornerShape(BeamTokens.RadiusCard),
        )
    if (onConfirm == null) return ring
    return ring.focusable().onKeyEvent { event ->
        val confirm = event.type == KeyEventType.KeyDown &&
            (event.key == Key.DirectionCenter || event.key == Key.Enter || event.key == Key.NumPadEnter)
        if (!confirm) {
            false
        } else {
            onConfirm()
            true
        }
    }
}
