package org.talktype.ime.debug

import android.app.Activity
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.util.Log
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/**
 * A tiny test app: a normal field, a password field and a phone field. `--es focus plain|password|phone`.
 *
 * Every text change of the plain field is logged as `TTField len=<n> text=<text>` so a script can read what was typed.
 * Task 48 adds two ways to behave like a busy real editor (Docs, WhatsApp):
 * - `--ei flap_ms N` restarts the input connection of the plain field every N ms (`restartInput`);
 * - `--ez flap_type true` also flips its `inputType` between two values on each restart, so the field key changes.
 * - `--ei jank_ms N` blocks this app's main thread for N ms every second (a slow editor, not a slow keyboard).
 */
class TestFieldActivity : Activity() {
    private val handler = Handler(Looper.getMainLooper())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        fun field(hint: String, type: Int) = EditText(this).apply {
            this.hint = hint; inputType = type; contentDescription = hint; tag = hint
        }
        val textType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        val plain = field("plain", textType)
        plain.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, st: Int, c: Int, a: Int) {}
            override fun onTextChanged(s: CharSequence?, st: Int, b: Int, c: Int) {}
            override fun afterTextChanged(s: Editable?) {
                Log.i(TAG, "len=${s?.length} text=${s.toString().replace("\n", "\\n")}")
            }
        })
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

        val flap = intent.getIntExtra("flap_ms", 0)
        if (flap > 0) {
            val flipType = intent.getBooleanExtra("flap_type", false)
            var odd = false
            handler.postDelayed(object : Runnable {
                override fun run() {
                    if (flipType) {
                        odd = !odd
                        plain.inputType = if (odd) textType or InputType.TYPE_TEXT_FLAG_AUTO_CORRECT else textType
                    }
                    getSystemService(InputMethodManager::class.java).restartInput(plain)
                    handler.postDelayed(this, flap.toLong())
                }
            }, 4000)
        }
        val jank = intent.getIntExtra("jank_ms", 0)
        if (jank > 0) {
            handler.postDelayed(object : Runnable {
                override fun run() {
                    Thread.sleep(jank.toLong())
                    handler.postDelayed(this, 1000)
                }
            }, 4000)
        }
    }

    override fun onDestroy() {
        handler.removeCallbacksAndMessages(null)
        super.onDestroy()
    }

    private companion object {
        const val TAG = "TTField"
    }
}
