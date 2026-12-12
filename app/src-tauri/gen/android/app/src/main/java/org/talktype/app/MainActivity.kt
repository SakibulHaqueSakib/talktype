package org.talktype.app

import android.content.res.Configuration
import android.graphics.Color
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.activity.enableEdgeToEdge
import org.talktype.ime.BundledModels

class MainActivity : TauriActivity() {
  private var webView: WebView? = null
  private var reloadOnWebView = false
  private var overlay: View? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    if (BundledModels.needsInstall(this)) startModelInstall()
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    this.webView = webView
    overlay?.bringToFront()
    if (reloadOnWebView) {
      reloadOnWebView = false
      webView.reload()
    }
  }

  private fun startModelInstall() {
    val dark = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
    val bg = if (dark) Color.parseColor("#141517") else Color.parseColor("#F8F8F7")
    val fg = if (dark) Color.parseColor("#F2F2F0") else Color.parseColor("#18191B")
    val muted = if (dark) Color.parseColor("#A5A7AD") else Color.parseColor("#5B5E66")
    val dp = resources.displayMetrics.density

    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      gravity = Gravity.CENTER
      setBackgroundColor(bg)
      val pad = (32 * dp).toInt()
      setPadding(pad, pad, pad, pad)
      elevation = 100f
      isClickable = true
      isFocusable = true
    }
    val title = TextView(this).apply {
      text = "Setting up TalkType"
      textSize = 22f
      setTextColor(fg)
      gravity = Gravity.CENTER
    }
    val status = TextView(this).apply {
      text = "Copying English models…"
      textSize = 15f
      setTextColor(muted)
      gravity = Gravity.CENTER
      setPadding(0, (12 * dp).toInt(), 0, (20 * dp).toInt())
    }
    val bar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
      max = 1000
      progress = 0
      layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
    }
    val retry = Button(this).apply {
      text = "Retry"
      visibility = View.GONE
      setOnClickListener {
        visibility = View.GONE
        status.text = "Copying English models…"
        bar.progress = 0
        runCopy(status, bar, this)
      }
    }
    root.addView(title)
    root.addView(status)
    root.addView(bar)
    root.addView(retry)

    val content = findViewById<ViewGroup>(android.R.id.content)
    overlay?.let { content.removeView(it) }
    content.addView(root, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
    overlay = root

    runCopy(status, bar, retry)
  }

  private fun runCopy(status: TextView, bar: ProgressBar, retry: Button) {
    val ctx = applicationContext
    Thread({
      try {
        BundledModels.ensureInstalled(ctx) { done, total ->
          val pct = if (total > 0) (done * 100 / total).toInt() else 0
          val permille = if (total > 0) (done * 1000 / total).toInt() else 0
          val mbDone = done / (1024 * 1024)
          val mbTotal = (total + 1024 * 1024 - 1) / (1024 * 1024)
          runOnUiThread {
            bar.progress = permille
            status.text = "Copying English models… $pct% ($mbDone / $mbTotal MB)"
          }
        }
        runOnUiThread {
          overlay?.let { (it.parent as? ViewGroup)?.removeView(it) }
          overlay = null
          val wv = webView
          if (wv != null) wv.post { wv.reload() } else reloadOnWebView = true
        }
      } catch (e: Exception) {
        Log.e("TalkType", "Bundled model install failed", e)
        runOnUiThread {
          status.text = "Could not install models: ${e.message ?: "unknown error"}"
          retry.visibility = View.VISIBLE
        }
      }
    }, "tt-model-copy").start()
  }
}
