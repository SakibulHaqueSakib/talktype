package org.talktype.ime

/**
 * The TextOps contract (docs/plan-app.md §3.1) as the Kotlin sink sees it. Mirrors `TextOpKind` in
 * core/talktype-core; the UniFFI binding will convert into these. `Erase.range` is not carried: the
 * sink verifies `expected` against the text before the caret, which is the check that matters (§4.5).
 */
sealed interface TextOp {
    val seq: Long
    val editor: Long

    data class Tentative(override val seq: Long, override val editor: Long, val text: String) : TextOp
    data class Commit(override val seq: Long, override val editor: Long, val stable: String, val rest: String) : TextOp
    data class Clear(override val seq: Long, override val editor: Long) : TextOp
    data class Erase(override val seq: Long, override val editor: Long, val expected: String) : TextOp
    data class Reinsert(override val seq: Long, override val editor: Long, val text: String, val after: String) : TextOp
    data class ShiftEnter(override val seq: Long, override val editor: Long) : TextOp
}

/** `Ack(seq, delivered)` / `Fail(seq, delivered_prefix, reason)` (§3.1). */
sealed interface Ack {
    val seq: Long

    data class Ok(override val seq: Long, val delivered: String) : Ack
    data class Fail(override val seq: Long, val deliveredPrefix: String, val reason: String) : Ack
}
