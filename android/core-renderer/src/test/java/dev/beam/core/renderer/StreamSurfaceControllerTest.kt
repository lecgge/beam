package dev.beam.core.renderer

import android.graphics.Canvas
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.view.Surface
import android.view.SurfaceHolder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [StreamSurfaceController] 的状态转移与 [SurfaceSource] 语义。
 *
 * 不依赖真实窗口：用假的 [SurfaceHolder] 驱动回调。
 */
class StreamSurfaceControllerTest {

    @Test
    fun `初始为 Detached 且表面为空`() {
        val controller = StreamSurfaceController()
        assertEquals(SurfacePhase.Detached, controller.phase)
        assertNull(controller.surface())
        assertEquals(0, controller.targetFps)
    }

    @Test
    fun `attach 后等待表面 已有表面则立即就绪`() {
        val surface = testSurface()
        val holder = FakeHolder(surface)
        val ready = mutableListOf<Surface>()
        val applied = mutableListOf<Pair<Surface, Int>>()
        val controller = StreamSurfaceController(
            onSurfaceReady = { ready += it },
            applyFrameRate = { s, fps -> applied += s to fps },
        )

        controller.attach(holder, 60)

        assertEquals(SurfacePhase.Ready, controller.phase)
        assertSame(surface, controller.surface())
        assertEquals(60, controller.targetFps)
        assertEquals(listOf(surface), ready)
        assertEquals(listOf(surface to 60), applied)
        assertTrue(holder.callbacks.contains(controller))
    }

    @Test
    fun `无表面时 attach 停在 Waiting 回调后再就绪`() {
        val holder = FakeHolder(null)
        val ready = mutableListOf<Surface>()
        val destroyed = mutableListOf<String>()
        val controller = StreamSurfaceController(
            onSurfaceReady = { ready += it },
            onSurfaceDestroyed = { destroyed += "destroyed" },
        )

        controller.attach(holder, 120)
        assertEquals(SurfacePhase.Waiting, controller.phase)
        assertNull(controller.surface())
        assertTrue(ready.isEmpty())

        val surface = testSurface()
        holder.current = surface
        holder.fireCreated()
        assertEquals(SurfacePhase.Ready, controller.phase)
        assertSame(surface, controller.surface())
        assertEquals(1, ready.size)

        holder.fireChanged()
        assertEquals(2, ready.size)
        assertSame(surface, controller.surface())

        holder.fireDestroyed()
        assertEquals(SurfacePhase.Waiting, controller.phase)
        assertNull(controller.surface())
        assertEquals(listOf("destroyed"), destroyed)
    }

    @Test
    fun `updateTargetFps 在就绪后重新应用 未就绪只记下帧率`() {
        val surface = testSurface()
        val holder = FakeHolder(null)
        val applied = mutableListOf<Int>()
        val controller = StreamSurfaceController(
            applyFrameRate = { _, fps -> applied += fps },
        )

        controller.attach(holder, 30)
        controller.updateTargetFps(90)
        assertEquals(90, controller.targetFps)
        assertTrue(applied.isEmpty())

        holder.current = surface
        holder.fireCreated()
        assertEquals(listOf(90), applied)

        controller.updateTargetFps(165)
        assertEquals(listOf(90, 165), applied)
        assertEquals(165, controller.targetFps)
        assertSame(surface, controller.surface())
    }

    @Test
    fun `detach 移除回调并在就绪时通知销毁`() {
        val holder = FakeHolder(testSurface())
        val destroyed = mutableListOf<Int>()
        val controller = StreamSurfaceController(
            onSurfaceDestroyed = { destroyed += 1 },
        )
        controller.attach(holder, 60)
        assertEquals(SurfacePhase.Ready, controller.phase)

        controller.detach()
        assertEquals(SurfacePhase.Detached, controller.phase)
        assertNull(controller.surface())
        assertTrue(holder.callbacks.isEmpty())
        assertEquals(listOf(1), destroyed)

        controller.detach()
        assertEquals(listOf(1), destroyed)
    }

    @Test
    fun `重复绑定同一个 holder 只更新帧率`() {
        val holder = FakeHolder(testSurface())
        val controller = StreamSurfaceController()
        controller.attach(holder, 60)
        controller.attach(holder, 120)
        assertEquals(1, holder.callbacks.size)
        assertEquals(120, controller.targetFps)
        assertEquals(SurfacePhase.Ready, controller.phase)
    }

    @Test
    fun `SurfaceSource 在销毁后不再交出旧表面`() {
        val first = testSurface()
        val holder = FakeHolder(first)
        val controller = StreamSurfaceController()
        controller.attach(holder, 60)
        val source: SurfaceSource = controller
        assertSame(first, source.surface())

        holder.fireDestroyed()
        assertNull(source.surface())

        val second = testSurface()
        holder.current = second
        holder.fireCreated()
        assertSame(second, source.surface())
    }

    private fun testSurface(): Surface = Surface(SurfaceTexture(1))

    /**
     * 只实现控制器会碰到的方法；其余返回默认值。
     */
    private class FakeHolder(var current: Surface?) : SurfaceHolder {
        val callbacks = mutableListOf<SurfaceHolder.Callback>()

        fun fireCreated() {
            callbacks.toList().forEach { it.surfaceCreated(this) }
        }

        fun fireChanged() {
            callbacks.toList().forEach { it.surfaceChanged(this, 0, 1, 1) }
        }

        fun fireDestroyed() {
            callbacks.toList().forEach { it.surfaceDestroyed(this) }
        }

        override fun addCallback(callback: SurfaceHolder.Callback) {
            callbacks.add(callback)
        }

        override fun removeCallback(callback: SurfaceHolder.Callback) {
            callbacks.remove(callback)
        }

        override fun isCreating(): Boolean = false

        @Deprecated("SurfaceHolder.setType")
        override fun setType(type: Int) = Unit

        override fun setFixedSize(width: Int, height: Int) = Unit

        override fun setSizeFromLayout() = Unit

        override fun setFormat(format: Int) = Unit

        override fun setKeepScreenOn(screenOn: Boolean) = Unit

        override fun lockCanvas(): Canvas? = null

        override fun lockCanvas(dirty: Rect?): Canvas? = null

        override fun unlockCanvasAndPost(canvas: Canvas) = Unit

        override fun getSurfaceFrame(): Rect = Rect()

        override fun getSurface(): Surface? = current

        override fun lockHardwareCanvas(): Canvas? = null
    }
}
