package com.agenthub.kit

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse

class SignInFormTest {
    @Test
    fun `the password never goes into saved state and must be typed again after a restore`() {
        val form = SignInForm("https://agenthub.example.com", "owner", "hunter2")
        assertFalse(form.saved().any { "hunter2" in it })
        assertEquals(SignInForm("https://agenthub.example.com", "owner", ""), SignInForm.restored(form.saved()))
    }
}
