// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.map

import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Choreographer
import android.view.SurfaceHolder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import org.brumie.ffi.MapException
import org.brumie.ffi.MapView

/**
 * The thread every GPU call of [map] runs on, and the surface callbacks that feed it.
 *
 * Frames come from this thread's [Choreographer], and only when needed: a frame callback is
 * posted when one was requested and none is pending yet, and re-posted only while
 * `renderFrame` says another frame is needed. A still map posts nothing.
 *
 * [vote] follows the same rhythm: active from the first frame request, idle once the last
 * frame was drawn and nothing was requested for [IDLE_HOLD_MS], so a quick series of gestures
 * keeps one fast rate instead of flapping.
 */
class RenderThread(
    private val map: MapView,
    private val vote: RefreshRateVote? = null,
) : SurfaceHolder.Callback {
    private val thread = HandlerThread("brumie-render").apply { start() }
    private val handler = Handler(thread.looper)

    /** A frame callback is posted (or about to be) and has not run yet. */
    private val framePending = AtomicBoolean(false)

    private val frameCallbacks = AtomicLong(0)

    /** Frame callbacks run so far. Any thread; lets the stats overlay skip reading the map's
     * stats while nothing draws. */
    val frameCount: Long get() = frameCallbacks.get()

    // Render thread only.
    private var choreographer: Choreographer? = null
    private var closed = false

    private val frameCallback = Choreographer.FrameCallback { frameTimeNanos ->
        framePending.set(false)
        if (closed) return@FrameCallback
        val more = map.renderFrame(frameTimeNanos)
        frameCallbacks.incrementAndGet()
        if (more) {
            postFrameCallback()
        } else {
            handler.removeCallbacks(idleCheck)
            handler.postDelayed(idleCheck, IDLE_HOLD_MS)
        }
    }

    /** Render thread: the hold after the last frame is over; idle unless a frame is coming. */
    private val idleCheck = Runnable { if (!closed && !framePending.get()) vote?.idle() }

    /** Asks for one frame at the next vsync. Any thread. */
    fun requestFrame() {
        vote?.active()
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
        handler.post { if (!closed) map.setDark(dark) }
        requestFrame()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        vote?.attach(holder.surface)
        val id = NativeWindows.acquire(holder.surface)
        val frame = holder.surfaceFrame
        val (width, height) = frame.width() to frame.height()
        handler.post {
            if (closed) return@post
            try {
                map.attachSurface(id.toULong(), width.toUInt(), height.toUInt())
            } catch (e: MapException) {
                // The kind only: errors carry nothing else.
                Log.w(TAG, "attachSurface failed: ${e::class.simpleName}")
            }
        }
        requestFrame()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        handler.post { if (!closed) map.resize(width.toUInt(), height.toUInt()) }
        requestFrame()
    }

    /** The surface goes away when this returns: wait until the map has let go of it. */
    override fun surfaceDestroyed(holder: SurfaceHolder) {
        vote?.detach()
        runAndWait { if (!closed) map.detachSurface() }
    }

    /** Detaches and closes the map on the render thread, then ends the thread. Main thread. */
    fun quit() {
        runAndWait {
            if (!closed) {
                closed = true
                choreographer?.removeFrameCallback(frameCallback)
                handler.removeCallbacks(idleCheck)
                map.detachSurface()
                map.close()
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

        /** How long the fast refresh rate is kept after the last frame. */
        const val IDLE_HOLD_MS = 500L
    }
}
