package org.talktype.ime

import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicInteger
import uniffi.talktype_ffi.EditorSink
import uniffi.talktype_ffi.Op
import uniffi.talktype_ffi.OpAck
import uniffi.talktype_ffi.OpKind

/**
 * The engine's view of the editor: the Rust worker thread calls [apply] and [readBack] and waits; the
 * [TextOpsApplier] runs them on the main thread, where the `InputConnection` is (it is main-thread only).
 * Nothing on the main thread ever waits for the engine, so this cannot deadlock.
 *
 * The connection can go away for a moment without the editor changing (an app re-binds its input connection, a
 * window loses focus): [detach] and [attach] bracket that. While detached the worker waits here, so the audio the
 * mic keeps delivering queues up in the engine and is typed, in order, once the same editor is back. If it is not
 * back within [graceMs], the op fails like any op for an editor that has gone.
 */
class EngineSink(
    private val applier: TextOpsApplier,
    private val main: Handler = Handler(Looper.getMainLooper()),
    private val graceMs: Long = GRACE_MS,
    private val mainTimeoutMs: Long = MAIN_TIMEOUT_MS,
    /** Called on the main thread after each op, for logs and tests. */
    private val onApplied: (TextOp, Ack) -> Unit = { _, _ -> },
) : EditorSink {
    /** The editor that has focus: the IME's editor id, or 0 for none. */
    @Volatile var editor: Long = 0

    private val gate = Object()
    @Volatile private var attached = true

    override fun focused(): Long = editor

    /** The editor's input connection is gone for now; ops wait for [attach] (or fail after the grace period). */
    fun detach() = synchronized(gate) { attached = false }

    /** The editor is back (or never left): release whatever waits. */
    fun attach() = synchronized(gate) {
        attached = true
        gate.notifyAll()
    }

    /** Waits, on the worker thread, until attached. False if the grace period ran out or the editor changed. */
    private fun awaitAttached(forEditor: Long): Boolean = synchronized(gate) {
        val end = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(graceMs)
        while (!attached && editor == forEditor && editor != 0L) {
            val left = TimeUnit.NANOSECONDS.toMillis(end - System.nanoTime())
            if (left <= 0) return false
            gate.wait(left)
        }
        attached && editor == forEditor
    }

    /**
     * An editor that is busy (re-binding, mid-restart) can refuse a commit or a composing update that it takes a
     * moment later. A refusal means nothing was applied, so asking again is safe and ends nothing: only a refusal
     * that persists fails the op, and with it the session.
     */
    override fun apply(op: Op): OpAck {
        var ack = applyOnce(op)
        var tries = 0
        while (ack is OpAck.Fail && ack.reason in RETRYABLE && ack.deliveredPrefix.isEmpty() && tries++ < RETRIES) {
            Thread.sleep(RETRY_MS)
            ack = applyOnce(op)
        }
        return ack
    }

    private fun applyOnce(op: Op): OpAck {
        if (!awaitAttached(op.editor)) return OpAck.Fail(op.seq, "", "field-closed")
        val textOp = toTextOp(op)
        val (ack, composing) = onMain {
            if (op.editor != editor || editor == 0L) {
                Ack.Fail(op.seq, "", "stale-editor") to false
            } else {
                val ack = applier.apply(textOp)
                runCatching { onApplied(textOp, ack) }
                val composing = applier.owned.isNotEmpty() &&
                    (textOp is TextOp.Tentative || textOp is TextOp.Commit)
                ack to composing
            }
        }
            ?: (Ack.Fail(op.seq, "", "main-thread-timeout") to false)
        return when (ack) {
            is Ack.Ok -> OpAck.Ok(ack.seq, ack.delivered, composing)
            is Ack.Fail -> OpAck.Fail(ack.seq, ack.deliveredPrefix, ack.reason)
        }
    }

    override fun readBack(editor: Long, ledger: String, typed: String): String {
        if (!awaitAttached(editor)) return ""
        return onMain { if (editor == this.editor) applier.readBack(ledger, typed) else "" } ?: ""
    }

    /**
     * Runs `f` on the main thread and waits for it. A busy main thread (a slow editor, a GC pause) only delays the
     * op: once `f` has started it is always waited for, because giving up on it would leave an edit of unknown
     * outcome. Null only if it never started within [mainTimeoutMs] (and it is then cancelled, so it never runs).
     */
    private fun <T> onMain(f: () -> T): T? {
        if (Looper.myLooper() == main.looper) return f()
        val state = AtomicInteger(PENDING)
        val task = FutureTask<T> {
            check(state.compareAndSet(PENDING, STARTED)) { "gave up before it started" }
            f()
        }
        if (!main.post(task)) return null
        return try {
            task.get(mainTimeoutMs, TimeUnit.MILLISECONDS)
        } catch (e: TimeoutException) {
            if (state.compareAndSet(PENDING, GAVE_UP)) {
                main.removeCallbacks(task)
                Log.w(TAG, "editor callback never started", e)
                null
            } else {
                waitRunning(task)
            }
        } catch (e: ExecutionException) {
            Log.w(TAG, "editor callback failed", e)
            null
        }
    }

    private fun <T> waitRunning(task: FutureTask<T>): T? = try {
        task.get()
    } catch (e: Exception) {
        Log.w(TAG, "editor callback failed", e)
        null
    }

    companion object {
        private const val TAG = "TTEngineSink"
        private const val PENDING = 0
        private const val STARTED = 1
        private const val GAVE_UP = 2
        /** How long the editor's connection may be gone before the session is over. */
        const val GRACE_MS = 2000L
        private val RETRYABLE = setOf("commit-rejected", "composing-rejected", "no-connection")
        private const val RETRIES = 3
        private const val RETRY_MS = 80L
        const val MAIN_TIMEOUT_MS = 8000L

        fun toTextOp(op: Op): TextOp = when (val k = op.kind) {
            is OpKind.Tentative -> TextOp.Tentative(op.seq, op.editor, k.text)
            is OpKind.Commit -> TextOp.Commit(op.seq, op.editor, k.stable, k.rest)
            is OpKind.Clear -> TextOp.Clear(op.seq, op.editor)
            is OpKind.Erase -> TextOp.Erase(op.seq, op.editor, k.expected)
            is OpKind.Reinsert -> TextOp.Reinsert(op.seq, op.editor, k.text, k.after)
            is OpKind.ShiftEnter -> TextOp.ShiftEnter(op.seq, op.editor)
        }
    }
}
