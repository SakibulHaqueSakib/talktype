package org.talktype.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** A text field with a caret, an optional selection and a composing region, behaving like an InputConnection. */
class FakeEditor(
    var text: String = "",
    private val rejectsComposing: Boolean = false,
    private val deleteWorks: Boolean = true,
) : EditorLink {
    var cursor = text.length
    var selEnd = cursor
    var composing: IntRange? = null // [start, end)
    var batchDepth = 0
    var shiftEnters = 0
    val calls = mutableListOf<String>()

    private fun replace(start: Int, end: Int, s: CharSequence) {
        text = text.substring(0, start) + s + text.substring(end)
        cursor = start + s.length
        selEnd = cursor
    }

    override fun beginBatchEdit(): Boolean { batchDepth++; calls += "begin"; return true }
    override fun endBatchEdit(): Boolean { batchDepth--; calls += "end"; return batchDepth >= 0 }
    override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
        calls += "compose:$text"
        if (rejectsComposing) { replace(cursor, cursor, text); return true }
        val c = composing
        val start = c?.first ?: minOf(cursor, selEnd)
        replace(start, c?.last?.plus(1)?.coerceAtMost(this.text.length) ?: maxOf(cursor, selEnd), text)
        composing = if (text.isEmpty()) null else start until start + text.length
        return true
    }
    override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
        calls += "commit:$text"
        val c = composing
        if (c != null) replace(c.first, c.last + 1, text) else replace(minOf(cursor, selEnd), maxOf(cursor, selEnd), text)
        composing = null
        return true
    }
    override fun finishComposingText(): Boolean { composing = null; return true }
    override fun deleteSurroundingText(before: Int, after: Int): Boolean {
        calls += "delete:$before"
        if (deleteWorks) {
            // As in BaseInputConnection, surrounding text excludes the composing region.
            val end = composing?.first ?: cursor
            val start = maxOf(0, end - before)
            text = text.removeRange(cursor, cursor + after).removeRange(start, end)
            cursor -= end - start
            selEnd = cursor
            composing = composing?.let { start until cursor }
        }
        return true
    }
    override fun getTextBeforeCursor(n: Int): CharSequence? = text.substring(maxOf(0, cursor - n), cursor)
    override fun getSelectedText(): CharSequence? = if (selEnd == cursor) null else text.substring(minOf(cursor, selEnd), maxOf(cursor, selEnd))
    override fun sendShiftEnter(): Boolean { shiftEnters++; return true }

    fun select(a: Int, b: Int) { cursor = a; selEnd = b }
}

class TextOpsApplierTest {
    private val ed = 7L
    private var seq = 0L
    private lateinit var applier: TextOpsApplier
    private lateinit var field: FakeEditor

    private fun setUp(f: FakeEditor) {
        field = f
        applier = TextOpsApplier().also { it.attach(f, ed) }
    }

    @Before fun before() = setUp(FakeEditor())

    private fun tentative(t: String, editor: Long = ed) = applier.apply(TextOp.Tentative(++seq, editor, t))
    private fun commit(s: String, r: String = "") = applier.apply(TextOp.Commit(++seq, ed, s, r))
    private fun erase(e: String) = applier.apply(TextOp.Erase(++seq, ed, e))

    @Test fun tentativeReplacesTheOwnedSpan() {
        tentative("hel"); tentative("hello wor")
        assertEquals("hello wor", field.text)
        assertEquals("hello wor", applier.owned)
        assertEquals(0 until 9, field.composing)
    }

    @Test fun commitSwapsSpanForStableThenOwnsRest() {
        tentative("hello wor")
        val ack = commit("hello ", "wor")
        assertEquals(Ack.Ok(seq, "hello "), ack)
        assertEquals("hello wor", field.text)
        assertEquals(6 until 9, field.composing)
        assertEquals("wor", applier.owned)
        assertEquals(0, field.batchDepth) // the batch is closed
        assertEquals(listOf("begin", "commit:hello ", "compose:wor", "end"), field.calls.takeLast(4))
    }

    @Test fun commitAllLeavesNoSpanAndNeverDuplicates() {
        tentative("Hello"); commit("Hello", ""); tentative(" wor"); commit(" world.", "")
        assertEquals("Hello world.", field.text)
        assertEquals(null, field.composing)
    }

    @Test fun clearRemovesTheSpanAndKeepsCommittedText() {
        setUp(FakeEditor("Hi "))
        tentative("draft"); applier.apply(TextOp.Clear(++seq, ed))
        assertEquals("Hi ", field.text)
        assertEquals("", applier.owned)
    }

    @Test fun staleEditorOpsAreDroppedAndFailed() {
        val ack = tentative("late", editor = 6)
        assertEquals(Ack.Fail(seq, "", "stale-editor"), ack)
        assertEquals("", field.text)
    }

    @Test fun attachClearsTheOldEditorsSpan() {
        tentative("typing")
        val old = field
        val next = FakeEditor()
        applier.attach(next, 8)
        assertEquals("", old.text)
        assertEquals(Ack.Fail(seq + 1, "", "stale-editor"), applier.apply(TextOp.Tentative(++seq, ed, "x")))
        assertEquals("", next.text)
    }

    @Test fun verifiedEraseDeletesExactlyTheExpectedText() {
        setUp(FakeEditor("Hello brave new world."))
        val ack = erase(" world.")
        assertEquals(Ack.Ok(seq, " world."), ack)
        assertEquals("Hello brave new", field.text)
        assertEquals(0, field.batchDepth)
    }

    @Test fun eraseRefusesWhenTheTextChanged() {
        setUp(FakeEditor("Hello brave new world."))
        assertEquals(Ack.Fail(1, "", "text-changed"), erase(" planet."))
        assertEquals("Hello brave new world.", field.text)
        assertTrue(field.calls.none { it.startsWith("delete") }) // no blind deletes
    }

    @Test fun eraseRefusesWithASelectionOrALiveSpan() {
        setUp(FakeEditor("Hello world."))
        field.select(6, 11)
        assertEquals(Ack.Fail(1, "", "selection"), erase("."))
        field.select(12, 12)
        tentative("typing")
        assertEquals(Ack.Fail(3, "", "span-active"), erase("typing"))
        assertEquals("Hello world.typing", field.text)
    }

    @Test fun eraseIsOnlyAckedWhenTheReReadConfirmsIt() {
        setUp(FakeEditor("Hello world.", deleteWorks = false))
        assertEquals(Ack.Fail(1, "", "unconfirmed"), erase(" world."))
    }

    @Test fun deletingTheWholeFieldStillRequiresAChangedReadBack() {
        setUp(FakeEditor("Hello.", deleteWorks = false))
        assertEquals(Ack.Fail(1, "", "unconfirmed"), erase("Hello."))
        assertEquals("Hello.", field.text)
    }

    @Test fun eraseCountsUtf16UnitsSoEmojiAreWholeDeleted() {
        setUp(FakeEditor("ok 😀")) // 😀 is two UTF-16 units
        assertEquals(Ack.Ok(1, " 😀"), erase(" 😀"))
        assertEquals("ok", field.text)
        assertTrue(field.calls.contains("delete:3"))
    }

    @Test fun eraseWithRepeatedCharactersStillVerifies() {
        setUp(FakeEditor("aaaa"))
        assertEquals(Ack.Ok(1, "aa"), erase("aa"))
        assertEquals("aa", field.text)
    }

    @Test fun reinsertPutsTheTextBackAfterVerifying() {
        setUp(FakeEditor("Hello brave new"))
        assertEquals(Ack.Ok(1, " world."), applier.apply(TextOp.Reinsert(1, ed, " world.", "Hello brave new")))
        assertEquals("Hello brave new world.", field.text)
        assertEquals(Ack.Fail(2, "", "text-changed"), applier.apply(TextOp.Reinsert(2, ed, "x", "different")))
        assertEquals("Hello brave new world.", field.text)
    }

    @Test fun shiftEnterSendsTheKey() {
        assertEquals(Ack.Ok(1, ""), applier.apply(TextOp.ShiftEnter(1, ed)))
        assertEquals(1, field.shiftEnters)
    }

    @Test fun anEditorThatRejectsComposingGoesCommitOnlyAndTheTypedDraftIsTakenBack() {
        setUp(FakeEditor(rejectsComposing = true))
        tentative("hel") // the editor types "hel" as plain text
        assertEquals("hel", field.text)
        applier.onSelectionUpdate(newSelStart = 3, candidatesStart = -1, candidatesEnd = -1)
        assertTrue(applier.commitOnly)
        assertEquals("", field.text) // draft removed, it was verifiably ours
        tentative("hello wor") // ignored now
        assertEquals("", field.text)
        assertEquals(Ack.Ok(seq + 1, "hello "), commit("hello ", "wor")) // rest is dropped, stable is typed
        assertEquals("hello ", field.text)
        assertEquals(null, field.composing)
    }

    @Test fun anEditorThatComposesIsNotMarkedCommitOnly() {
        tentative("hel")
        applier.onSelectionUpdate(newSelStart = 3, candidatesStart = 0, candidatesEnd = 3)
        assertFalse(applier.commitOnly)
        tentative("hello")
        applier.onSelectionUpdate(newSelStart = 5, candidatesStart = 0, candidatesEnd = 5)
        assertFalse(applier.commitOnly)
    }

    @Test fun typeNullEditorsStartCommitOnly() {
        val f = FakeEditor()
        applier = TextOpsApplier().also { it.attach(f, ed, forceCommitOnly = true) }
        assertEquals(Ack.Ok(1, ""), tentative("hi"))
        assertEquals("", f.text)
        commit("hi")
        assertEquals("hi", f.text)
    }

    @Test fun noConnectionFailsInsteadOfThrowing() {
        applier.attach(null, ed)
        assertEquals(Ack.Fail(1, "", "no-connection"), tentative("x"))
    }

    @Test fun readBackReturnsTheTailOfTheLedgerTheEditorShows() {
        commit("Hello world. ")
        assertEquals("Hello world. ", applier.readBack("Hello world. ", "Hello world. "))
        commit("Next one.")
        assertEquals("Hello world. Next one.", applier.readBack("Hello world. Next one.", "Next one."))
        // Text the user typed before ours is not ours: only the common tail counts.
        setUp(FakeEditor("abc"))
        commit(" Hi")
        assertEquals(" Hi", applier.readBack("xx Hi", " Hi"))
    }

    @Test fun readBackLooksPastTheOwnedSpan() {
        commit("Hello ", "wor")
        assertEquals("Hello ", applier.readBack("Hello ", "Hello "))
    }

    @Test fun readBackIsEmptyWhenTheTextIsNotThere() {
        commit("Hello ")
        field.text = "Hellp "; field.cursor = 6; field.selEnd = 6 // the app changed it
        assertEquals("", applier.readBack("Hello ", "Hello "))
        applier.attach(null, ed)
        assertEquals("", applier.readBack("Hello ", "Hello "))
    }

    // --- the same editor on a new connection (an app that restarts its input; task 48) ---

    @Test fun a_restart_that_finished_the_composing_text_does_not_make_it_typed_twice() {
        applier.apply(TextOp.Tentative(++seq, ed, "hello wor"))
        field.composing = null // the editor finished the composing text when it restarted input
        applier.rebind(field)
        assertEquals("hello wor", applier.owned)
        assertEquals("hello wor", field.text)
        applier.apply(TextOp.Commit(++seq, ed, "hello world", ""))
        assertEquals("hello world", field.text)
    }

    @Test fun restartWithLivePreviewDoesNotEatPrecedingWords() {
        commit("Keep these words ", "hello")
        applier.rebind(field)
        commit("hello world")
        assertEquals("Keep these words hello world", field.text)
    }

    @Test fun refusingPreviewAfterStableCommitDoesNotStopOrRepeatIt() {
        val busy = object : EditorLink by field {
            override fun setComposingText(text: CharSequence, newCursorPosition: Int) = false
        }
        applier.attach(busy, ed)
        assertEquals(Ack.Ok(1, "one "), commit("one ", "tw"))
        assertTrue(applier.commitOnly)
        assertEquals(Ack.Ok(2, "two"), commit("two"))
        assertEquals("one two", field.text)
    }

    @Test fun a_restart_that_kept_the_composing_text_leaves_one_copy() {
        applier.apply(TextOp.Tentative(++seq, ed, "one two"))
        applier.rebind(field)
        assertEquals("one two", field.text)
        applier.apply(TextOp.Commit(++seq, ed, "one two three", ""))
        assertEquals("one two three", field.text)
    }

    @Test fun after_a_restart_text_that_is_not_the_owned_span_is_left_alone() {
        applier.apply(TextOp.Tentative(++seq, ed, "maybe"))
        field.composing = null
        field.text = "something else"
        field.cursor = field.text.length
        applier.rebind(field)
        assertEquals("", applier.owned)
        assertEquals("something else", field.text)
    }

    @Test fun a_detached_applier_keeps_its_owned_span_for_the_rebind() {
        applier.apply(TextOp.Tentative(++seq, ed, "keep me"))
        applier.detach()
        assertEquals("keep me", applier.owned)
        assertEquals("no-connection", (applier.apply(TextOp.Commit(++seq, ed, "x", "")) as Ack.Fail).reason)
        applier.rebind(field)
        assertEquals("keep me", field.text)
    }

    @Test fun a_restart_between_two_updates_leaves_only_the_current_span() {
        applier.apply(TextOp.Tentative(++seq, ed, "many people"))
        field.composing = null // the editor finished it: the next update goes in after it
        applier.apply(TextOp.Tentative(++seq, ed, "many people don't"))
        assertEquals("many peoplemany people don't", field.text)
        applier.rebind(field)
        assertEquals("many people don't", field.text)
        applier.apply(TextOp.Commit(++seq, ed, "Many people don't", ""))
        assertEquals("Many people don't", field.text)
    }

    @Test fun a_connection_that_cannot_be_read_yet_keeps_the_owned_span_for_the_next_event() {
        applier.apply(TextOp.Tentative(++seq, ed, "hello wor"))
        field.composing = null
        val unready = object : EditorLink by field { override fun getTextBeforeCursor(n: Int): CharSequence? = null }
        applier.rebind(unready)
        assertEquals("hello wor", applier.owned)
        applier.onSelectionUpdate(field.text.length, -1, -1) // an event of the restart, now readable
        applier.rebind(field)
        assertEquals("hello wor", field.text)
        assertEquals("hello wor", applier.owned)
    }
}
