package dev.beam.core.renderer

import android.view.Surface
import android.view.SurfaceHolder

/**
 * Surface 生命周期阶段（§3.12 `:core-renderer`）。
 *
 * `Detached`：未绑定 holder。
 * `Waiting`：已绑定，表面尚未创建或已被销毁。
 * `Ready`：表面可用，[SurfaceSource.surface] 返回它。
 */
enum class SurfacePhase {
    Detached,
    Waiting,
    Ready,
}

/**
 * 串流表面控制器（§3.12 `:core-renderer` 接管 Surface 生命周期）。
 *
 * `:feature-stream` 只负责把 `SurfaceView.holder` 交进来。
 * `surfaceCreated` / `surfaceChanged` 时调用 [SurfaceFrameRate.apply]，
 * 并通知 [onSurfaceReady]；`surfaceDestroyed` 与 [detach] 通知 [onSurfaceDestroyed]。
 *
 * 同时实现 [SurfaceSource]：只有 [SurfacePhase.Ready] 时 [surface] 非空。
 */
class StreamSurfaceController(
    /** 表面就绪（创建或尺寸变化）。 */
    var onSurfaceReady: (Surface) -> Unit = {},
    /** 表面销毁，或仍处于就绪态时被 [detach]。 */
    var onSurfaceDestroyed: () -> Unit = {},
    private val applyFrameRate: (Surface, Int) -> Unit = { surface, fps ->
        SurfaceFrameRate.apply(surface, fps)
    },
) : SurfaceHolder.Callback, SurfaceSource {

    /** 当前阶段。 */
    var phase: SurfacePhase = SurfacePhase.Detached
        private set

    /** 最近一次交给 [SurfaceFrameRate] 的目标帧率；未设置时为 0。 */
    var targetFps: Int = 0
        private set

    private var bound: SurfaceHolder? = null
    private var current: Surface? = null

    /**
     * 绑定 holder，并按 [targetFps] 设置刷新率。
     *
     * 若 holder 上已经有表面（回调注册之前就创建好了），立刻走就绪路径。
     * 重复绑定同一个 holder 只更新帧率。
     */
    fun attach(holder: SurfaceHolder, targetFps: Int) {
        if (bound === holder) {
            updateTargetFps(targetFps)
            return
        }
        detach()
        this.targetFps = targetFps
        bound = holder
        phase = SurfacePhase.Waiting
        holder.addCallback(this)
        val existing = holder.surface
        if (existing != null) {
            publishReady(existing)
        }
    }

    /**
     * 解除绑定。
     *
     * 若表面仍就绪，会回调 [onSurfaceDestroyed] 一次。
     */
    fun detach() {
        val holder = bound
        val wasReady = phase == SurfacePhase.Ready
        holder?.removeCallback(this)
        bound = null
        current = null
        phase = SurfacePhase.Detached
        if (wasReady) {
            onSurfaceDestroyed()
        }
    }

    /**
     * 更新目标帧率。
     *
     * 表面已就绪时立刻重新 [SurfaceFrameRate.apply]。
     */
    fun updateTargetFps(fps: Int) {
        targetFps = fps
        val surface = current
        if (phase == SurfacePhase.Ready && surface != null) {
            applyFrameRate(surface, fps)
        }
    }

    /** 当前可用表面；未就绪时返回 null。 */
    override fun surface(): Surface? = if (phase == SurfacePhase.Ready) current else null

    override fun surfaceCreated(holder: SurfaceHolder) {
        publishReady(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        publishReady(holder.surface)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        val wasReady = phase == SurfacePhase.Ready
        current = null
        if (bound != null) {
            phase = SurfacePhase.Waiting
        }
        if (wasReady) {
            onSurfaceDestroyed()
        }
    }

    private fun publishReady(surface: Surface?) {
        if (surface == null || bound == null) return
        current = surface
        phase = SurfacePhase.Ready
        applyFrameRate(surface, targetFps)
        onSurfaceReady(surface)
    }
}
