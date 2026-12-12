package org.talktype.ime

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.talktype_ffi.Op
import uniffi.talktype_ffi.OpAck
import uniffi.talktype_ffi.OpKind

/** An editor that turns down its first `refuse` commits and composing updates, as a busy one does. */
private class Flaky(private val inner: FakeEditor, var refuse: Int) : EditorLink by inner {
    override fun commitText(text: CharSequence, newCursorPosition: Int) =
        if (refuse-- > 0) false else inner.commitText(text, newCursorPosition)

    override fun setComposingText(text: CharSequence, newCursorPosition: Int) =
        if (refuse-- > 0) false else inner.setComposingText(text, newCursorPosition)
}

/** On the plain JVM both loopers are null, so the sink runs editor calls inline: the waiting logic is what is tested. */
class EngineSinkTest {
    private val editorId = 7L
    private fun sink(applier: TextOpsApplier, graceMs: Long = 2000) =
        EngineSink(applier, graceMs = graceMs).also { it.editor = editorId }

    private fun commit(seq: Long, text: String) = Op(seq, editorId, OpKind.Commit(text, ""))

    @Test fun a_refused_commit_is_asked_again_and_goes_through() {
        val field = FakeEditor()
        val applier = TextOpsApplier().also { it.attach(Flaky(field, 2), editorId) }
        val ack = sink(applier).apply(commit(1, "hello"))
        assertTrue(ack.toString(), ack is OpAck.Ok && ack.delivered == "hello")
        assertEquals("hello", field.text)
    }

    @Test fun a_commit_that_stays_refused_fails_after_its_retries() {
        val field = FakeEditor()
        val applier = TextOpsApplier().also { it.attach(Flaky(field, 99), editorId) }
        val ack = sink(applier).apply(commit(1, "hello"))
        assertTrue(ack is OpAck.Fail && ack.reason == "commit-rejected")
        assertEquals("", field.text)
    }

    @Test fun a_refused_tentative_is_not_a_failure() {
        val field = FakeEditor()
        val applier = TextOpsApplier().also { it.attach(Flaky(field, 99), editorId) }
        val ack = applier.apply(TextOp.Tentative(1, editorId, "hel"))
        assertTrue(ack is Ack.Ok)
        assertEquals("", applier.owned)
    }

    @Test fun ops_wait_while_detached_and_are_typed_in_order_when_the_editor_is_back() {
        val field = FakeEditor()
        val applier = TextOpsApplier().also { it.attach(field, editorId) }
        val sink = sink(applier)
        sink.detach()
        val acks = mutableListOf<OpAck>()
        val done = CountDownLatch(2)
        val worker = Thread {
            acks += sink.apply(commit(1, "one "))
            done.countDown()
            acks += sink.apply(commit(2, "two"))
            done.countDown()
        }
        worker.start()
        assertTrue("typed while detached", !done.await(300, TimeUnit.MILLISECONDS) && field.text.isEmpty())
        sink.attach()
        assertTrue(done.await(2, TimeUnit.SECONDS))
        assertEquals("one two", field.text)
        assertTrue(acks.all { it is OpAck.Ok })
    }

    @Test fun the_wait_ends_when_the_editor_does_not_come_back() {
        val applier = TextOpsApplier().also { it.attach(FakeEditor(), editorId) }
        val sink = sink(applier, graceMs = 150)
        sink.detach()
        val ack = AtomicReference<OpAck>()
        val t = Thread { ack.set(sink.apply(commit(1, "lost"))) }
        t.start()
        t.join(2000)
        val result = ack.get()
        assertTrue(result.toString(), result is OpAck.Fail && result.reason == "field-closed")
    }

    @Test fun an_op_for_another_editor_never_waits_or_types() {
        val field = FakeEditor()
        val applier = TextOpsApplier().also { it.attach(field, editorId) }
        val ack = sink(applier).apply(Op(1, 99, OpKind.Commit("wrong", "")))
        assertTrue(ack is OpAck.Fail)
        assertEquals("", field.text)
    }
}
