package org.talktype.ime.debug

import android.app.Activity
import android.os.Bundle
import android.text.InputType
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/** A tiny test app: a normal field, a password field and a phone field. `--es focus plain|password|phone`. */
class TestFieldActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        fun field(hint: String, type: Int) = EditText(this).apply {
            this.hint = hint; inputType = type; contentDescription = hint; tag = hint
        }
        val plain = field("plain", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES)
        val pass = field("password", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
        val phone = field("phone", InputType.TYPE_CLASS_PHONE)
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24, 96, 24, 24)
            addView(TextView(context).apply { text = "TalkType test fields"; textSize = 16f })
            addView(plain); addView(pass); addView(phone)
        }
        setContentView(col)
        val which = when (intent.getStringExtra("focus")) { "password" -> pass; "phone" -> phone; else -> plain }
        which.requestFocus()
        which.post { getSystemService(InputMethodManager::class.java).showSoftInput(which, 0) }
    }
}
