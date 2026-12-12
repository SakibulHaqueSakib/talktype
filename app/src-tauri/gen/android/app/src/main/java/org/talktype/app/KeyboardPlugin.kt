package org.talktype.app

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import android.view.ViewTreeObserver
import android.view.inputmethod.InputMethodManager
import app.tauri.annotation.Command
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import androidx.core.view.WindowCompat

/** What the companion's onboarding and Home need from Android: keyboard enabled/selected, mic grant. */
@TauriPlugin(permissions = [Permission(strings = [Manifest.permission.RECORD_AUDIO], alias = "microphone")])
class KeyboardPlugin(private val activity: Activity) : Plugin(activity) {
  private fun imm() = activity.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager

  private fun state(): JSObject {
    val pkg = activity.packageName
    val enabled = imm().enabledInputMethodList.any { it.packageName == pkg }
    val current = Settings.Secure.getString(activity.contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD).orEmpty()
    val mic = activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
    return JSObject().put("enabled", enabled).put("selected", current.startsWith("$pkg/")).put("mic", mic)
  }

  @Command fun state(invoke: Invoke) = invoke.resolve(state())

  /** System "Keyboards" list, where the user switches TalkType on. */
  @Command
  fun openKeyboardSettings(invoke: Invoke) {
    activity.startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
    invoke.resolve()
  }

  /** The system keyboard picker. Resolves with the new state once the picker closes and focus returns. */
  @Command
  fun showKeyboardPicker(invoke: Invoke) {
    activity.runOnUiThread {
      val decor = activity.window.decorView
      var lost = false
      var done = false
      fun finish() {
        if (!done) {
          done = true
          invoke.resolve(state())
        }
      }
      val listener = object : ViewTreeObserver.OnWindowFocusChangeListener {
        override fun onWindowFocusChanged(hasFocus: Boolean) {
          if (!hasFocus) lost = true
          else if (lost) {
            decor.viewTreeObserver.removeOnWindowFocusChangeListener(this)
            decor.postDelayed({ finish() }, 150)
          }
        }
      }
      decor.viewTreeObserver.addOnWindowFocusChangeListener(listener)
      imm().showInputMethodPicker()
      decor.postDelayed({
        if (!lost && !done) {
          decor.viewTreeObserver.removeOnWindowFocusChangeListener(listener)
          finish()
        }
      }, 1500)
    }
  }

  /** Asks for RECORD_AUDIO and answers with the new state. After a "don't ask again" the dialog never shows. */
  @Command
  fun askMic(invoke: Invoke) {
    if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) invoke.resolve(state())
    else requestPermissionForAlias("microphone", invoke, "micAnswered")
  }

  @PermissionCallback
  fun micAnswered(invoke: Invoke) = invoke.resolve(state())

  @Command
  fun openAppSettings(invoke: Invoke) {
    activity.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", activity.packageName, null)))
    invoke.resolve()
  }

  /** Status and navigation bar icons: dark on a light page (`light` = true), light on a dark one. */
  @Command
  fun setSystemBars(invoke: Invoke) {
    val light = invoke.getArgs().optBoolean("light", true)
    activity.runOnUiThread {
      WindowCompat.getInsetsController(activity.window, activity.window.decorView).apply {
        isAppearanceLightStatusBars = light
        isAppearanceLightNavigationBars = light
      }
    }
    invoke.resolve()
  }
}
