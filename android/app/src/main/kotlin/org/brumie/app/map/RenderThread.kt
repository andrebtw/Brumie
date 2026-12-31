// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Choreographer
import android.view.SurfaceHolder
import androidx.compose.ui.geometry.Rect
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import org.brumie.ffi.InternalException
import org.brumie.ffi.MapException
import org.brumie.ffi.MapView
import org.brumie.ffi.ScreenRect

/**
 * The thread every GPU call of [map] runs on, and the surface callbacks that feed it.
 *
 * Frames come from this thread's [Choreographer], and only when needed: a frame callback is
 * posted when one was requested and none is pending yet, and re-posted only while
 * `renderFrame` says another frame is needed. A still map posts nothing.
 *
 * [vote] follows the same rhythm: active from the first [requestFrame] (or once a [pollFrame]
 * finds the map moving, see [FastRatePolicy]), idle once the map has stopped and nothing was
 * requested for [IDLE_HOLD_MS], so a quick series of gestures keeps one fast rate instead of
 * flapping.
 */
class RenderThread(
    private val map: MapView,
    private val vote: RefreshRateVote? = null,
) : SurfaceHolder.Callback {
    private val thread = HandlerThread("brumie-render").apply { start() }
    private val handler = Handler(thread.looper)

    /** A frame callback is posted (or about to be) and has not run yet. */
    private val framePending = AtomicBoolean(false)

    private val policy = FastRatePolicy()

    private val frameCallbacks = AtomicLong(0)

    /** Frame callbacks run so far. Any thread; lets the stats overlay skip reading the map's
     * stats while nothing draws. */
    val frameCount: Long get() = frameCallbacks.get()

    // Render thread only.
    private var choreographer: Choreographer? = null
    private var closed = false
    private var gpuErrorsSeen = 0L

    private val frameCallback = Choreographer.FrameCallback { frameTimeNanos ->
        framePending.set(false)
        if (closed) return@FrameCallback
        policy.frameStarted()
        var more = false
        // A failed frame counts as "no more frames": wait for the next request.
        guarded("renderFrame") { more = map.renderFrame(frameTimeNanos) }
        frameCallbacks.incrementAndGet()
        logGpuErrors()
        when (policy.frameDone(more)) {
            RateChange.RAISE -> vote?.active()
            RateChange.HOLD -> {
                handler.removeCallbacks(idleCheck)
                handler.postDelayed(idleCheck, IDLE_HOLD_MS)
            }
            RateChange.KEEP -> Unit
        }
        if (more) postFrameCallback()
    }

    /** Render thread: the hold after the last motion is over; idle unless the map moves again. */
    private val idleCheck = Runnable { if (!closed && policy.mayIdle()) vote?.idle() }

    /**
     * Runs one map call. A Rust panic (`InternalException`) or a [MapException] must not end the
     * render thread: log the call and the class name only (never the message, a panic message
     * could carry anything) and go on. True when the call went through.
     */
    private inline fun guarded(call: String, block: () -> Unit): Boolean =
        try {
            block()
            true
        } catch (e: InternalException) {
            Log.w(TAG, "$call failed: ${e::class.simpleName}")
            false
        } catch (e: MapException) {
            Log.w(TAG, "$call failed: ${e::class.simpleName}")
            false
        }

    /** Render thread: logs when the GPU reported errors since the last frame (kind and count). */
    private fun logGpuErrors() {
        var n = 0L
        var kind: Any? = null
        if (!guarded("gpuErrorCount") { n = map.gpuErrorCount().toLong(); kind = map.lastGpuError() }) return
        if (n > gpuErrorsSeen) {
            gpuErrorsSeen = n
            Log.w(TAG, "GPU error: $kind (total $n)")
        }
    }

    /** Asks for one frame at the next vsync, and for the fast rate: the map changes. Any thread. */
    fun requestFrame() {
        policy.wake()
        vote?.active()
        postFrame()
    }

    /**
     * Asks for one frame at the next vsync in case something changed (a new fix). The fast rate
     * comes only if that frame starts a motion. Any thread.
     */
    fun pollFrame() = postFrame()

    private fun postFrame() {
        if (framePending.compareAndSet(false, true)) {
            handler.post { choreographer().postFrameCallback(frameCallback) }
        }
    }

    /** Render thread: posts the next frame callback unless one is already pending. */
    private fun postFrameCallback() {
        if (framePending.compareAndSet(false, true)) choreographer().postFrameCallback(frameCallback)
    }

    private fun choreographer(): Choreographer =
        choreographer ?: Choreographer.getInstance().also { choreographer = it }

    fun setDark(dark: Boolean) {
        handler.post { if (!closed) guarded("setDark") { map.setDark(dark) } }
        requestFrame()
    }

    /** The UI over the map, in surface px: labels keep clear of it. Any thread. */
    fun setCovered(rects: List<Rect>) {
        val screen = rects.map { ScreenRect(it.left, it.top, it.right, it.bottom) }
        handler.post { if (!closed) guarded("setCoveredRects") { map.setCoveredRects(screen) } }
        requestFrame()
    }

    /** Where the car sits across the map in follow mode, a fraction of its width. Any thread. */
    fun setPuckX(fraction: Double) {
        handler.post { if (!closed) guarded("setPuckX") { map.setPuckX(fraction) } }
        requestFrame()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        vote?.attach(holder.surface)
        val id = NativeWindows.acquire(holder.surface)
        val frame = holder.surfaceFrame
        val (width, height) = frame.width() to frame.height()
        handler.post {
            if (closed) return@post
            guarded("attachSurface") { map.attachSurface(id.toULong(), width.toUInt(), height.toUInt()) }
        }
        requestFrame()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        handler.post {
            if (!closed) guarded("resize") { map.resize(width.toUInt(), height.toUInt()) }
        }
        requestFrame()
    }

    /** The surface goes away when this returns: wait until the map has let go of it. */
    override fun surfaceDestroyed(holder: SurfaceHolder) {
        vote?.detach()
        runAndWait { if (!closed) guarded("detachSurface") { map.detachSurface() } }
    }

    /** Detaches and closes the map on the render thread, then ends the thread. Main thread. */
    fun quit() {
        runAndWait {
            if (!closed) {
                closed = true
                choreographer?.removeFrameCallback(frameCallback)
                handler.removeCallbacks(idleCheck)
                guarded("detachSurface") { map.detachSurface() }
                guarded("close") { map.close() }
            }
        }
        thread.quitSafely()
        vote?.close()
    }

    /** Runs [block] on the render thread and waits for it (bounded). No lock is held meanwhile. */
    private fun runAndWait(block: () -> Unit) {
        val done = CountDownLatch(1)
        val posted = handler.post {
            try {
                block()
            } finally {
                done.countDown()
            }
        }
        if (posted && !done.await(WAIT_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            Log.w(TAG, "render thread did not answer in time")
        }
    }

    private companion object {
        const val TAG = "BrumieRender"
        const val WAIT_TIMEOUT_MS = 2_000L

        /** How long the fast refresh rate is kept after the last motion. */
        const val IDLE_HOLD_MS = 500L
    }
}
