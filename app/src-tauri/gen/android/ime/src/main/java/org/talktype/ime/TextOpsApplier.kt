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
        earlier.clear()
        pendingRebind = false
        awaitingEcho = false
        lastSelStart = -1
        commitOnly = forceCommitOnly
    }

    /**
     * The connection is gone for a moment but the editor is the same (the keyboard waits for it to come back): keep the
     * owned span as it is, since the editor may have finished it as plain text and [rebind] has to find it.
     */
    fun detach() {
        link = null
        pendingRebind = false
        awaitingEcho = false
    }

    /**
     * The same editor again, on a new connection. An editor that restarts its input finishes the composing text: what
     * the engine still owns is then plain text before the caret, and committing the words again would type them twice.
     * So the owned span is put back as composing text, but only if that is exactly what the editor shows before the
     * caret, with nothing selected (the verified-edit rule: nothing is touched on a guess). Otherwise it is forgotten.
     */
    fun rebind(newLink: EditorLink?, forceCommitOnly: Boolean = false) {
        link = newLink
        awaitingEcho = false
        lastSelStart = -1
        commitOnly = commitOnly || forceCommitOnly
        val l = newLink
        if (owned.isEmpty() || l == null) { earlier.clear(); pendingRebind = false; return }
        try {
            // A restarting editor often reports the new connection before it can be read: nothing is decided on a
            // null read. The span is kept, and the next event of the restart ([onSelectionUpdate] too) asks again.
            // One snapshot instead of one synchronous editor round trip per earlier hypothesis.
            val before = l.getTextBeforeCursor(owned.length + (earlier.maxOfOrNull { it.length } ?: 0))?.toString()
            pendingRebind = before == null
            if (before == null) return
            val duplicate = earlier.firstOrNull { before.endsWith(it + owned) }.orEmpty()
            val expected = duplicate + owned
            earlier.clear()
            if (!before.endsWith(expected) || !l.getSelectedText().isNullOrEmpty()) {
                owned = ""
                return
            }
            l.beginBatchEdit()
            try {
                // Android excludes a live composing region from deleteSurroundingText.
                // Finish it first or a restart can erase the *preceding* words.
                if (!l.finishComposingText() ||
                    l.getTextBeforeCursor(expected.length)?.toString() != expected ||
                    !l.getSelectedText().isNullOrEmpty() ||
                    !l.deleteSurroundingText(expected.length, 0) ||
                    !l.setComposingText(owned, 1)
                ) owned = ""
            } finally {
                l.endBatchEdit()
            }
            awaitingEcho = owned.isNotEmpty()
        } catch (e: RuntimeException) {
            owned = ""
        }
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

    // What the owned span was before each of its recent updates, newest first: if an editor finished the composing text
    // behind our back, one of these is now plain text just before the current span ([rebind] looks for it).
    private val earlier = ArrayDeque<String>()
    private var pendingRebind = false

    private fun setOwned(l: EditorLink, text: String): Boolean {
        if (!l.setComposingText(text, 1)) return false
        if (owned.isNotEmpty() && owned != text) {
            earlier.addFirst(owned)
            if (earlier.size > EARLIER) earlier.removeLast()
        }
        owned = text
        awaitingEcho = text.isNotEmpty()
        return true
    }

    private fun tentative(l: EditorLink, op: TextOp.Tentative): Ack {
        if (commitOnly) return Ack.Ok(op.seq, "") // nothing is typed until it is stable
        if (op.text.isEmpty() && owned.isEmpty()) return Ack.Ok(op.seq, "")
        // Tentative text is only a preview: an editor that refuses it must not end the session. Nothing is lost,
        // since the words stay with the engine until they are committed.
        setOwned(l, op.text) // on a refusal the owned span stays what it was
        return Ack.Ok(op.seq, "")
    }

    private fun commit(l: EditorLink, op: TextOp.Commit): Ack {
        l.beginBatchEdit()
        try {
            if (op.stable.isNotEmpty()) {
                if (!l.commitText(op.stable, 1)) return Ack.Fail(op.seq, "", "commit-rejected")
                owned = ""
                earlier.clear()
                awaitingEcho = false
            } else if (owned.isNotEmpty()) {
                l.setComposingText("", 1)
                l.finishComposingText()
                owned = ""
                awaitingEcho = false
            }
            if (op.rest.isNotEmpty() && !commitOnly && !setOwned(l, op.rest)) {
                // The stable words already landed. The rest is only a preview:
                // the engine retains it and will commit it when stable.
                commitOnly = true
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
        if (pendingRebind) {
            rebind(l)
            return // this event predates the restored composing span
        }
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
        const val EARLIER = 6
    }
}
