package org.talktype.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TranslationTest {
    @Test fun missingOnlyWhenOnAndKnownNotInstalled() {
        val bn = targetByCode("bn")!!
        assertFalse(TranslationState(on = false, target = bn, installed = emptySet()).missing)
        // Not asked yet: not "missing", so the keyboard does not flash a warning while it checks.
        assertFalse(TranslationState(on = true, target = bn, installed = null).missing)
        assertTrue(TranslationState(on = true, target = bn, installed = setOf("es")).missing)
        assertFalse(TranslationState(on = true, target = bn, installed = setOf("bn")).missing)
    }

    @Test fun missingMessageNamesThePack() {
        val state = TranslationState(on = true, target = targetByCode("bn")!!, installed = emptySet())
        assertEquals("Download the English → Bengali pack in TalkType", state.missingMessage)
    }

    @Test fun targetsAreTheEnglishOutPacksTheEngineKnows() {
        assertEquals(listOf("es", "bn", "zh-Hans", "zh-Hant"), TARGETS.map { it.code })
        assertNull(targetByCode("yue"))
        assertNull(targetByCode("en"))
    }
}
