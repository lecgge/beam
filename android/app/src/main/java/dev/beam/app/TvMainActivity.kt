package dev.beam.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import dev.beam.feature.stream.StreamImmersive

/**
 * Android TV 入口（§3.12 `:app` 职责包含「TV 入口」）。
 *
 * 与手机端共用 [BeamRoot]，但传入 `isTv = true`：
 * - 字号整体放大（TV 观看距离更远，§3.12 `:app` 职责）；
 * - 发现 / 配对 / 设置页的可交互项带 D-pad 焦点与主色描边
 *   （见 `core-data` 的 `tvFocusTarget`）。手机端 `isTv = false`，外观不变。
 *
 * TV 端通过 `LEANBACK_LAUNCHER` 出现在系统启动器里，
 * 且 manifest 中 `android.software.leanback` 声明为 `required="false"`，
 * 因此同一个 APK 同时支持手机与 TV。
 */
class TvMainActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // 全屏沉浸（PP-04）：与手机端一致，系统栏滑动临时显示。
        StreamImmersive.configureEdgeToEdge(window)
        val container = (application as BeamApplication).container
        setContent {
            BeamRoot(container = container, isTv = true)
        }
    }
}
