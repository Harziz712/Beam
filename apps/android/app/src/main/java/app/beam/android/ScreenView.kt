package app.beam.android

import android.app.Activity
import android.content.pm.ActivityInfo
import android.view.HapticFeedbackConstants
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlin.math.abs
import kotlin.math.hypot

/**
 * The PC's screen, live. Tap to click there; drag to move the pointer; hold for a
 * right-click; hold then drag to drag; pinch to zoom; two fingers to scroll.
 * [full] fills the phone, turned sideways.
 */
@Composable
fun ScreenTab(pc: Device, linkReady: Boolean, full: Boolean, onFull: (Boolean) -> Unit, onKeyboard: () -> Unit) {
    val watch by Beam.screen.collectAsState()
    val frame by Beam.screenFrame.collectAsState()
    var attempt by remember { mutableStateOf(0) }

    // Start watching once the remote link is up (so the PC asks "Allow" only once).
    DisposableEffect(pc.id, linkReady, attempt) {
        if (linkReady) BeamCore.screenConnect(pc.id, 1600)
        onDispose {
            BeamCore.screenDisconnect()
            Beam.screenFrame.value = null
        }
    }
    FullScreen(full)

    Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Box(
            Modifier.weight(1f).fillMaxWidth().clip(RoundedCornerShape(if (full) 0.dp else 18.dp)).background(Color.Black)
                .then(if (full) Modifier else Modifier.border(1.dp, Line, RoundedCornerShape(18.dp))),
            contentAlignment = Alignment.Center,
        ) {
            val f = frame
            when {
                f != null -> Viewer(f, "Screen of ${pc.name} (${f.width}×${f.height})")
                watch.state == "denied" || watch.state == "closed" -> Column(
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(20.dp),
                ) {
                    Text(watch.message ?: "Not connected.", color = Color(0xFFFFD2CC), fontSize = 13.sp, textAlign = TextAlign.Center)
                    TextButton(onClick = { attempt++ }) { Text("Try again", color = Amber) }
                }
                else -> Waiting(if (linkReady) "Getting ${pc.name}'s screen…" else "Connecting…")
            }
            if (full) {
                Row(Modifier.align(Alignment.TopEnd).padding(10.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Floating(R.drawable.ic_keyboard, "Keyboard", onKeyboard)
                    Floating(R.drawable.ic_back, "Leave full screen") { onFull(false) }
                }
            }
        }
        if (!full) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth().height(50.dp)) {
                Tool("Keyboard", R.drawable.ic_keyboard, Modifier.weight(1f), onKeyboard)
                Tool("Right-click", null, Modifier.weight(1f)) { Remote.click(1) }
                Tool("Full screen", R.drawable.ic_pc, Modifier.weight(1f)) { onFull(true) }
            }
            Text("Tap to click · drag to point · hold to right-click · pinch to zoom · two fingers to scroll", color = Color(0xFF5E6672), fontSize = 11.5.sp, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth())
        }
    }
}

@Composable
private fun Viewer(frame: androidx.compose.ui.graphics.ImageBitmap, label: String) {
    val view = LocalView.current
    var scale by remember { mutableFloatStateOf(1f) }
    var pan by remember { mutableStateOf(Offset.Zero) }
    var marker by remember { mutableStateOf<Offset?>(null) }
    BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        // The picture's box: as big as fits, keeping the PC's shape.
        val ratio = frame.width.toFloat() / frame.height
        val boxW = if (maxWidth / maxHeight > ratio) maxHeight * ratio else maxWidth
        val boxH = boxW / ratio
        Box(
            Modifier.size(boxW, boxH)
                .semantics { contentDescription = label }
                .pointerInput(frame.width, frame.height) {
                    screenGestures(
                        size = { size },
                        scale = { scale }, pan = { pan },
                        onTransform = { s, p -> scale = s; pan = clampPan(p, s, size) },
                        onPoint = { at -> marker = at },
                        haptic = { view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK) },
                    )
                },
        ) {
            Image(
                frame, contentDescription = null, contentScale = ContentScale.FillBounds, filterQuality = FilterQuality.Medium,
                modifier = Modifier.fillMaxSize().graphicsLayer {
                    transformOrigin = TransformOrigin(0f, 0f)
                    scaleX = scale; scaleY = scale
                    translationX = pan.x; translationY = pan.y
                },
            )
            marker?.let { m ->
                val pulse by rememberInfiniteTransition(label = "touch").animateFloat(0f, 1f, infiniteRepeatable(tween(700, easing = LinearEasing), RepeatMode.Restart), label = "p")
                Canvas(Modifier.fillMaxSize()) {
                    drawCircle(Amber.copy(alpha = .35f * (1 - pulse)), 10.dp.toPx() + 16.dp.toPx() * pulse, m)
                    drawCircle(Amber, 3.dp.toPx(), m)
                }
            }
        }
    }
}

private fun clampPan(p: Offset, scale: Float, size: IntSize): Offset {
    val minX = size.width * (1 - scale)
    val minY = size.height * (1 - scale)
    return Offset(p.x.coerceIn(minX, 0f), p.y.coerceIn(minY, 0f))
}

/** Where a touch lands on the PC screen, as fractions 0..1. */
private fun toScreen(at: Offset, size: IntSize, scale: Float, pan: Offset): Pair<Float, Float> {
    val x = (at.x - pan.x) / scale / size.width
    val y = (at.y - pan.y) / scale / size.height
    return x.coerceIn(0f, 1f) to y.coerceIn(0f, 1f)
}

private suspend fun androidx.compose.ui.input.pointer.PointerInputScope.screenGestures(
    size: () -> IntSize,
    scale: () -> Float,
    pan: () -> Offset,
    onTransform: (Float, Offset) -> Unit,
    onPoint: (Offset?) -> Unit,
    haptic: () -> Unit,
) {
    val slop = viewConfiguration.touchSlop
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        val start = down.uptimeMillis
        var moved = 0f
        var fingers = 1
        var held = false      // finger stayed still long enough: right-click or drag
        var dragging = false
        var scrollRest = 0f
        var last = down.position
        var end = start
        fun point(at: Offset) {
            val (fx, fy) = toScreen(at, size(), scale(), pan())
            Remote.pointAt(fx, fy)
            onPoint(at)
        }
        while (true) {
            val ev = awaitPointerEvent(PointerEventPass.Main)
            val pressed = ev.changes.filter { it.pressed }
            end = ev.changes.maxOf { it.uptimeMillis }
            if (pressed.isEmpty()) break
            fingers = maxOf(fingers, pressed.size)
            if (pressed.size >= 2) {
                // Pinch to zoom and move around; at normal size, two fingers scroll.
                val a = pressed[0]
                val b = pressed[1]
                val before = hypot(a.previousPosition.x - b.previousPosition.x, a.previousPosition.y - b.previousPosition.y)
                val now = hypot(a.position.x - b.position.x, a.position.y - b.position.y)
                val mid = (a.position + b.position) / 2f
                val midBefore = (a.previousPosition + b.previousPosition) / 2f
                val zoom = if (before > 0f) now / before else 1f
                val s0 = scale()
                val s1 = (s0 * zoom).coerceIn(1f, 5f)
                moved += abs(now - before) + (mid - midBefore).getDistance()
                if (abs(zoom - 1f) > 0.004f || s0 > 1.01f) {
                    // Keep the point between the fingers in place while zooming.
                    val p = pan()
                    val newPan = mid - (midBefore - p) * (s1 / s0)
                    onTransform(s1, newPan)
                } else {
                    scrollRest += -(mid.y - midBefore.y) / 18.dp.toPx()
                    val n = scrollRest.toInt()
                    if (n != 0) {
                        Remote.scroll(0, n)
                        scrollRest -= n
                    }
                }
            } else if (fingers == 1) {
                val c = pressed[0]
                moved += (c.position - last).getDistance()
                if (!held && moved < slop && c.uptimeMillis - start > 450) {
                    held = true
                    haptic()
                }
                if (moved > slop) {
                    if (held && !dragging) {
                        // Hold, then move: drag from where the finger went down.
                        dragging = true
                        point(down.position)
                        Remote.press(0, true)
                    }
                    point(c.position)
                }
                last = c.position
            }
            ev.changes.forEach { it.consume() }
        }
        when {
            dragging -> Remote.press(0, false)
            fingers >= 2 -> {}
            moved < slop && held -> { point(down.position); Remote.click(1) }
            moved < slop && end - start < 450 -> { haptic(); point(down.position); Remote.click(0) }
        }
        onPoint(null)
    }
}

/** Full screen: turn sideways and hide the status and navigation bars. */
@Composable
private fun FullScreen(on: Boolean) {
    val activity = LocalContext.current as? Activity ?: return
    DisposableEffect(on) {
        val insets = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
        if (on) {
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            insets.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            insets.hide(WindowInsetsCompat.Type.systemBars())
        }
        onDispose {
            if (on) {
                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                insets.show(WindowInsetsCompat.Type.systemBars())
            }
        }
    }
}

@Composable
private fun Waiting(text: String) {
    val a by rememberInfiniteTransition(label = "wait").animateFloat(.3f, 1f, infiniteRepeatable(tween(800), RepeatMode.Reverse), label = "a")
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Image(painterResource(R.drawable.ic_pc), null, Modifier.size(44.dp).graphicsLayer { alpha = a }, colorFilter = ColorFilter.tint(Amber))
        Spacer(Modifier.height(10.dp))
        Text(text, color = Muted, fontSize = 13.sp)
    }
}

@Composable
private fun Tool(label: String, icon: Int?, modifier: Modifier, onClick: () -> Unit) {
    Row(
        modifier.fillMaxSize().clip(RoundedCornerShape(14.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(14.dp)).clickable(onClick = onClick)
            .semantics { contentDescription = label },
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center,
    ) {
        if (icon != null) {
            Image(painterResource(icon), null, Modifier.size(17.dp), colorFilter = ColorFilter.tint(Text1))
            Spacer(Modifier.width(6.dp))
        }
        Text(label, color = Text1, fontSize = 12.5.sp, fontWeight = FontWeight.Medium, maxLines = 1)
    }
}

@Composable
private fun Floating(icon: Int, label: String, onClick: () -> Unit) {
    Box(
        Modifier.size(44.dp).clip(CircleShape).background(Color(0xCC0B0D10)).border(1.dp, Line2, CircleShape).clickable(onClick = onClick).semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { Image(painterResource(icon), null, Modifier.size(20.dp), colorFilter = ColorFilter.tint(Text1)) }
}
