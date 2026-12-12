package org.talktype.ime

import android.annotation.SuppressLint
import android.view.MotionEvent
import android.view.View

/** Binds the same touch and accessibility gesture to either command pad. */
@SuppressLint("ClickableViewAccessibility")
internal class CommandPadTouch(
    private val pad: View,
    private val onEdge: (CommandEdge, Long) -> Unit,
) {
    private val gesture = CommandGesture()
    private val accessibilityTimeout = Runnable { cancel() }
    val active: Boolean get() = gesture.active

    init {
        pad.isFocusable = true
        pad.setOnLongClickListener {
            emit(gesture.accessibilityAction(), System.nanoTime())
            true
        }
        pad.setOnClickListener {
            if (gesture.accessibilityActive) emit(gesture.accessibilityAction(), System.nanoTime())
        }
        pad.addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
            override fun onViewAttachedToWindow(v: View) = Unit
            override fun onViewDetachedFromWindow(v: View) = cancel()
        })
        pad.setOnTouchListener { _, e ->
            fun inside(i: Int) = i >= 0 && e.getX(i) >= 0 && e.getX(i) < pad.width &&
                e.getY(i) >= 0 && e.getY(i) < pad.height
            val edge = when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    pad.parent?.requestDisallowInterceptTouchEvent(true)
                    gesture.down(e.getPointerId(e.actionIndex))
                }
                MotionEvent.ACTION_MOVE -> gesture.move { inside(e.findPointerIndex(it)) }
                MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_UP ->
                    gesture.up(e.getPointerId(e.actionIndex), inside(e.actionIndex))
                MotionEvent.ACTION_CANCEL -> gesture.cancel()
                else -> null
            }
            emit(edge, e.eventTime * 1_000_000)
            true
        }
    }

    fun cancel() = emit(gesture.cancel(), System.nanoTime())

    private fun emit(edge: CommandEdge?, atNs: Long) {
        if (edge == null) return
        pad.removeCallbacks(accessibilityTimeout)
        if (gesture.accessibilityActive) pad.postDelayed(accessibilityTimeout, 15_000)
        pad.isPressed = edge == CommandEdge.DOWN
        onEdge(edge, atNs)
    }
}
