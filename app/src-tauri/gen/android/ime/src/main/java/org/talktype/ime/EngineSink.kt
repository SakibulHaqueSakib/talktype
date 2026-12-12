package org.talktype.ime

import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import uniffi.talktype_ffi.EditorSink
import uniffi.talktype_ffi.Op
import uniffi.talktype_ffi.OpAck
import uniffi.talktype_ffi.OpKind

/**
 * The engine's view of the editor: the Rust worker thread calls [apply] and [readBack] and waits; the
 * [TextOpsApplier] runs them on the main thread, where the `InputConnection` is (it is main-thread only).
 * Nothing on the main thread ever waits for the engine, so this cannot deadlock.
 */
class EngineSink(
    private val applier: TextOpsApplier,
    private val main: Handler = Handler(Looper.getMainLooper()),
    /** Called on the main thread after each op, for logs and tests. */
    private val onApplied: (TextOp, Ack) -> Unit = { _, _ -> },
) : EditorSink {
    /** The editor that has focus: the IME's editor id, or 0 for none. */
    @Volatile var editor: Long = 0

    override fun focused(): Long = editor

    override fun apply(op: Op): OpAck {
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

    override fun readBack(editor: Long, ledger: String, typed: String): String =
        onMain { if (editor == this.editor) applier.readBack(ledger, typed) else "" } ?: ""

    /** Runs `f` on the main thread and waits for it; null if it did not run within 3 s. */
    private fun <T> onMain(f: () -> T): T? {
        if (Looper.myLooper() == main.looper) return f()
        val task = FutureTask(f)
        if (!main.post(task)) return null
        return try {
            task.get(3, TimeUnit.SECONDS)
        } catch (e: TimeoutException) {
            task.cancel(false)
            Log.w(TAG, "editor callback timed out", e)
            null
        } catch (e: ExecutionException) {
            Log.w(TAG, "editor callback failed", e)
            null
        }
    }

    companion object {
        private const val TAG = "TTEngineSink"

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
