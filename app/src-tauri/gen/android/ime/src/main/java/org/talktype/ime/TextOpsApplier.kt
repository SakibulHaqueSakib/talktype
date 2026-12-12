package org.talktype.ime

import android.view.KeyEvent
import android.view.inputmethod.InputConnection

/** The slice of `InputConnection` the applier uses, so tests can run on the plain JVM with a fake editor. */
interface EditorLink {
    fun beginBatchEdit(): Boolean
    fun endBatchEdit(): Boolean
    fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean
    fun commitText(text: CharSequence, newCursorPosition: Int): Boolean
    fun finishComposingText(): Boolean
    fun deleteSurroundingText(before: Int, after: Int): Boolean
    fun getTextBeforeCursor(n: Int): CharSequence?
    fun getSelectedText(): CharSequence?
    fun sendShiftEnter(): Boolean
}

class IcLink(private val ic: InputConnection) : EditorLink {
    override fun beginBatchEdit() = ic.beginBatchEdit()
    override fun endBatchEdit() = ic.endBatchEdit()
    override fun setComposingText(text: CharSequence, newCursorPosition: Int) = ic.setComposingText(text, newCursorPosition)
    override fun commitText(text: CharSequence, newCursorPosition: Int) = ic.commitText(text, newCursorPosition)
    override fun finishComposingText() = ic.finishComposingText()
    override fun deleteSurroundingText(before: Int, after: Int) = ic.deleteSurroundingText(before, after)
    override fun getTextBeforeCursor(n: Int): CharSequence? = ic.getTextBeforeCursor(n, 0)
    override fun getSelectedText(): CharSequence? = ic.getSelectedText(0)
    override fun sendShiftEnter(): Boolean {
        val t = System.currentTimeMillis()
        val shift = KeyEvent.META_SHIFT_ON
        val down = KeyEvent(t, t, KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER, 0, shift)
        val up = KeyEvent(t, t, KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ENTER, 0, shift)
        return ic.sendKeyEvent(down) && ic.sendKeyEvent(up)
    }
}

/**
 * Applies TextOps to one editor (§3.1–3.3, §4.5). Main thread only, like the InputConnection itself.
 *
 * - Ops whose `editor` isn't the current one are dropped (answered with `Fail`).
 * - Tentative text is the *owned span*: the IME's composing region. `Commit` swaps it for final text inside
 *   one batch edit and makes `rest` the new span.
 * - Erase and Reinsert are verified against the text before the caret, in a batch edit, then re-read.
 *   No blind deletes: any mismatch, a selection, or a live owned span refuses.
 * - An editor that ignores composing text is found from `onUpdateSelection` ([onSelectionUpdate]); from then on
 *   it gets commit-only ops (Tentative does nothing, Commit drops `rest`).
 */
class TextOpsApplier {
    private var link: EditorLink? = null
    private var editor: Long = 0

    /** Text currently in the owned span (what we last passed to setComposingText), "" if none. */
    var owned: String = ""
        private set
    var commitOnly = false
        private set

    // Waiting for the editor to echo our last composing text through onUpdateSelection.
    private var awaitingEcho = false
    private var lastSelStart = -1

    /** A new input session. The old connection, if still valid, gets its owned span cleared first. */
    fun attach(newLink: EditorLink?, newEditor: Long, forceCommitOnly: Boolean = false) {
        link?.let { old ->
            if (owned.isNotEmpty()) runCatching { old.setComposingText("", 1); old.finishComposingText() }
        }
        link = newLink
        editor = newEditor
        owned = ""
        awaitingEcho = false
        lastSelStart = -1
        commitOnly = forceCommitOnly
    }

    fun apply(op: TextOp): Ack {
        if (op.editor != editor) return Ack.Fail(op.seq, "", "stale-editor")
        val l = link ?: return Ack.Fail(op.seq, "", "no-connection")
        return try {
            when (op) {
                is TextOp.Tentative -> tentative(l, op)
                is TextOp.Commit -> commit(l, op)
                is TextOp.Clear -> clear(l, op)
                is TextOp.Erase -> erase(l, op)
                is TextOp.Reinsert -> reinsert(l, op)
                is TextOp.ShiftEnter -> if (l.sendShiftEnter()) Ack.Ok(op.seq, "") else Ack.Fail(op.seq, "", "key-rejected")
            }
        } catch (e: RuntimeException) { // dead connection (DeadObjectException is wrapped by the framework)
            Ack.Fail(op.seq, "", "exception:${e.javaClass.simpleName}")
        }
    }

    private fun setOwned(l: EditorLink, text: String): Boolean {
        if (!l.setComposingText(text, 1)) return false
        owned = text
        awaitingEcho = text.isNotEmpty()
        return true
    }

    private fun tentative(l: EditorLink, op: TextOp.Tentative): Ack {
        if (commitOnly) return Ack.Ok(op.seq, "") // nothing is typed until it is stable
        if (op.text.isEmpty() && owned.isEmpty()) return Ack.Ok(op.seq, "")
        return if (setOwned(l, op.text)) Ack.Ok(op.seq, "") else Ack.Fail(op.seq, "", "composing-rejected")
    }

    private fun commit(l: EditorLink, op: TextOp.Commit): Ack {
        l.beginBatchEdit()
        try {
            if (op.stable.isNotEmpty()) {
                if (!l.commitText(op.stable, 1)) return Ack.Fail(op.seq, "", "commit-rejected")
                owned = ""
                awaitingEcho = false
            } else if (owned.isNotEmpty()) {
                l.setComposingText("", 1)
                l.finishComposingText()
                owned = ""
                awaitingEcho = false
            }
            if (op.rest.isNotEmpty() && !commitOnly && !setOwned(l, op.rest)) {
                return Ack.Fail(op.seq, op.stable, "composing-rejected")
            }
        } finally {
            l.endBatchEdit()
        }
        return Ack.Ok(op.seq, op.stable)
    }

    private fun clear(l: EditorLink, op: TextOp.Clear): Ack {
        if (owned.isNotEmpty()) {
            l.setComposingText("", 1)
            l.finishComposingText()
            owned = ""
            awaitingEcho = false
        }
        return Ack.Ok(op.seq, "")
    }

    /** Common checks for verified edits: nothing selected, no live owned span, `expected` ends the text before the caret. */
    private fun verify(l: EditorLink, seq: Long, expected: String): Ack.Fail? {
        if (owned.isNotEmpty()) return Ack.Fail(seq, "", "span-active")
        if (!l.getSelectedText().isNullOrEmpty()) return Ack.Fail(seq, "", "selection")
        if (expected.isEmpty()) return null
        val before = l.getTextBeforeCursor(expected.length)?.toString() ?: return Ack.Fail(seq, "", "unreadable")
        return if (before.endsWith(expected)) null else Ack.Fail(seq, "", "text-changed")
    }

    private fun erase(l: EditorLink, op: TextOp.Erase): Ack {
        if (op.expected.isEmpty()) return Ack.Ok(op.seq, "")
        verify(l, op.seq, op.expected)?.let { return it }
        val window = op.expected.length + CONTEXT
        val full = l.getTextBeforeCursor(window)?.toString() ?: return Ack.Fail(op.seq, "", "unreadable")
        if (!full.endsWith(op.expected)) return Ack.Fail(op.seq, "", "text-changed")
        l.beginBatchEdit()
        val ok = try { l.deleteSurroundingText(op.expected.length, 0) } finally { l.endBatchEdit() }
        // Re-read: what is before the caret now must be what was before the erased text.
        val after = l.getTextBeforeCursor(window)?.toString()
        val want = full.dropLast(op.expected.length)
        if (!ok || after == null || after == full || !after.endsWith(want)) return Ack.Fail(op.seq, "", "unconfirmed")
        return Ack.Ok(op.seq, op.expected)
    }

    private fun reinsert(l: EditorLink, op: TextOp.Reinsert): Ack {
        if (op.text.isEmpty()) return Ack.Ok(op.seq, "")
        verify(l, op.seq, op.after)?.let { return it }
        l.beginBatchEdit()
        val ok = try { l.commitText(op.text, 1) } finally { l.endBatchEdit() }
        val after = l.getTextBeforeCursor(op.text.length)?.toString()
        if (!ok || after == null || !after.endsWith(op.text)) return Ack.Fail(op.seq, "", "unconfirmed")
        return Ack.Ok(op.seq, op.text)
    }

    /**
     * The engine's read-back (§4.5): after `typed` was committed, the longest tail of `ledger` (all text typed
     * this session) that the editor shows right before the caret, or "" if the editor can't be read or the
     * text is not there. The owned span (the `rest` of the commit) sits at the caret and is looked past.
     * Only text confirmed like this is ever erased.
     */
    fun readBack(ledger: String, typed: String): String {
        val l = link ?: return ""
        val window = minOf(ledger.length, CONTEXT * 64)
        val raw = try { l.getTextBeforeCursor(window + owned.length)?.toString() } catch (e: RuntimeException) { null } ?: return ""
        val shown = if (owned.isEmpty()) raw else if (raw.endsWith(owned)) raw.dropLast(owned.length) else return ""
        var k = 0
        while (k < shown.length && k < ledger.length && shown[shown.length - 1 - k] == ledger[ledger.length - 1 - k]) k++
        // Not in the middle of a surrogate pair: the tail must be valid text.
        if (k > 0 && k < ledger.length && Character.isLowSurrogate(ledger[ledger.length - k])) k--
        return if (k >= typed.length && k > 0) ledger.takeLast(k) else ""
    }

    /**
     * From `InputMethodService.onUpdateSelection`. If we just set composing text and the editor reports no
     * composing region (candidates start/end are -1) while the caret moved, it ignores composing text: take
     * back what it typed as plain text (only if it is verifiably still there) and go commit-only.
     * ponytail: a selection update that was already in flight could be mistaken for the echo; the cost is one
     * commit-only editor that could have composed. Revisit with the M2 matrix (§3.9).
     */
    fun onSelectionUpdate(newSelStart: Int, candidatesStart: Int, candidatesEnd: Int) {
        val l = link
        val moved = newSelStart != lastSelStart
        lastSelStart = newSelStart
        if (!awaitingEcho || l == null) return
        if (candidatesStart >= 0 && candidatesEnd >= 0) { // composing region exists: the editor accepts it
            awaitingEcho = false
            return
        }
        if (!moved) return
        awaitingEcho = false
        commitOnly = true
        val typed = owned
        owned = ""
        val before = l.getTextBeforeCursor(typed.length)?.toString()
        if (before == typed) l.deleteSurroundingText(typed.length, 0)
    }

    private companion object {
        const val CONTEXT = 16
    }
}
